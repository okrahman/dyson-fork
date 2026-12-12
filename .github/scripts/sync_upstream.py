"""Daily fork sync. Only Git objects enter the merge, never an upstream worktree."""
import argparse
import base64
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import NamedTuple
from urllib.parse import urlencode


FORK = "okrahman/dyson-fork"
BASE = "master"
REVIEW = "automation/upstream-sync-review"
MARKER = "<!-- managed: daily-upstream-sync -->"
SUBJECT = "Sync upstream into the fork"
REVIEW_TITLE = "Upstream sync conflict — review proposed replacements"
FAILURE_TITLE = "Upstream sync conflict — candidate CI failed"
BOT = "github-actions[bot]"
EMAIL = "41898282+github-actions[bot]@users.noreply.github.com"
SCRIPT = ".github/scripts/sync_upstream.py"
WORKFLOW = ".github/workflows/sync-upstream.yml"
VALIDATION_WORKFLOW = ".github/workflows/ci.yml"
CANDIDATE_REF = "refs/heads/sync-candidate"
DIRECT_MODES = {"fast-forward", "clean merge"}
MODES = DIRECT_MODES | {"included", "review"}
OID = re.compile(r"[0-9a-f]{40}")


class SyncError(Exception):
    pass


class SyncPlan(NamedTuple):
    mode: str
    base: str
    source: str
    target: str
    review: str
    lifecycle: str


class ReviewState(NamedTuple):
    active: dict | None
    merged: dict | None
    latest: dict | None

    def pin(self) -> str:
        # The open head is checked against the observed ref separately, including
        # after our own push. Ignore GitHub's volatile test-merge SHA on open PRs.
        if not any(self):
            return "none"
        evidence: list[list | None] = []
        for field, row in self._asdict().items():
            if row is None:
                evidence.append(None)
                continue
            identity = [row["number"], row.get("title"), row["body"]]
            if field != "active":
                identity.extend([row["head"]["sha"], row["merged_at"], row.get("merge_commit_sha"),
                                 row["head"]["repo"]["full_name"], row["base"]["repo"]["full_name"]])
            evidence.append(identity)
        return hashlib.sha256(json.dumps(evidence).encode()).hexdigest()


class Remote:
    def __init__(self, url, token=""):
        self.url = url
        self.config = {}
        if token:
            basic = base64.b64encode(("x-access-token:" + token).encode()).decode()
            self.config = {
                "GIT_CONFIG_COUNT": "1",
                "GIT_CONFIG_KEY_0": f"http.{url}.extraheader",
                "GIT_CONFIG_VALUE_0": "Authorization: Basic " + basic,
            }


class Git:
    def __init__(self, directory):
        self.directory = Path(directory)
        self.repo = self.directory / "objects.git"
        self.env = {
            "PATH": os.environ["PATH"], "HOME": str(self.directory), "LC_ALL": "C",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_ATTR_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0",
            "GIT_AUTHOR_NAME": BOT, "GIT_COMMITTER_NAME": BOT,
            "GIT_AUTHOR_EMAIL": EMAIL, "GIT_COMMITTER_EMAIL": EMAIL,
        }
        subprocess.run(["git", "init", "--bare", "--quiet", "--template=", self.repo],
                       env=self.env, check=True)

    def run(self, *args, data=None, env=None, allowed=(0,)):
        proc = subprocess.run(["git", "--literal-pathspecs", "-c", "http.followRedirects=false", *args], cwd=self.repo,
                              env=self.env | (env or {}), input=data, capture_output=True)
        if proc.returncode not in allowed:
            # Quote Git diagnostics so paths or remote output cannot issue runner commands.
            raise SyncError(f"git {args[0]} failed ({proc.returncode}): "
                            + ascii(os.fsdecode(proc.stderr))[:2500])
        return proc

    def sha(self, *args):
        return self.run(*args).stdout.decode("ascii").strip()

    def refs(self, remote):
        lines = self.run("ls-remote", "--symref", remote.url, "HEAD", f"refs/heads/{BASE}",
                         f"refs/heads/{REVIEW}", env=remote.config).stdout.decode().splitlines()
        refs = {}
        for line in lines:
            value, ref = line.split("\t", 1)
            if not value.startswith("ref: "):
                refs[ref] = value
        if f"ref: refs/heads/{BASE}\tHEAD" not in lines or refs.get("HEAD") != refs.get(f"refs/heads/{BASE}"):
            raise SyncError(f"Expected default branch {BASE}, found another default or missing ref")
        return refs["HEAD"], refs.get(f"refs/heads/{REVIEW}")

    def fetch(self, remote, ref, expected):
        self.run("fetch", "--no-tags", "--no-recurse-submodules", remote.url,
                 f"refs/heads/{ref}", env=remote.config)
        if self.sha("rev-parse", "FETCH_HEAD") != expected:
            raise SyncError(f"{ref} changed during fetch; rerun")

    def ancestor(self, older, newer):
        return self.run("merge-base", "--is-ancestor", older, newer, allowed=(0, 1)).returncode == 0

    def push(self, remote, ref, new, old):
        # pre-push sees the server's advertisement. Validate the exact old OID even
        # if another writer rewound the ref or fast-forwarded to our merge's parent.
        # receive-pack then compares that advertised old OID during its ref update.
        hooks = self.directory / "hooks"
        hooks.mkdir(exist_ok=True)
        hook = hooks / "pre-push"
        hook.write_text('#!/bin/sh\nread -r localref new remoteref old || exit 1\n'
                        '[ "$remoteref" = "$EXPECTED_REF" ] && [ "$old" = "$EXPECTED_OLD" ] && '
                        '[ "$new" = "$EXPECTED_NEW" ] && ! read -r extra\n')
        hook.chmod(0o700)
        target = f"refs/heads/{ref}"
        options = []
        if ref == REVIEW:
            options.append(f"--force-with-lease={target}:{old or ''}")
        elif ref != BASE or not self.ancestor(old, new):
            raise SyncError("Refusing a non-fast-forward default branch update")
        self.run("-c", f"core.hooksPath={hooks}", "push", "--porcelain", *options, remote.url,
                 f"{new}:{target}", env=remote.config | {
                     "EXPECTED_REF": target, "EXPECTED_OLD": old or "0" * len(new), "EXPECTED_NEW": new})


def merge_tree(git, base, source, favor=False):
    options = ["-Xtheirs"] if favor else []
    proc = git.run("merge-tree", "--write-tree", "-z", "--messages", "--name-only",
                   *options, base, source, allowed=(0, 1))
    fields = iter(proc.stdout.split(b"\0"))
    tree = next(fields).decode("ascii")
    paths = set()
    for path in fields:
        if not path:
            break
        paths.add(path)
    conflicts = []
    for count in fields:
        if not count:
            break
        related = [next(fields) for _ in range(int(count))]
        kind, _message = next(fields), next(fields)
        if kind.startswith(b"CONFLICT"):
            conflicts.append((kind, related))
            paths.update(related)
    if proc.returncode and not paths:
        raise SyncError("Git reported a conflict without paths; manual review required")
    return tree, paths, conflicts


def rename_blobs(git, revision, names):
    entries = git.run("ls-tree", "-z", revision, "--", *names).stdout
    blobs = {}
    for record in filter(None, entries.split(b"\0")):
        metadata, name = record.split(b"\t", 1)
        if metadata.split()[1] != b"blob":
            raise SyncError("Non-blob in divergent rename; manual review required")
        blobs[name] = metadata
    return blobs


def resolve_structural(git, tree, paths, conflicts, base, source):
    supported = {b"CONFLICT (modify/delete)", b"CONFLICT (rename/delete)",
                 b"CONFLICT (rename/rename)", b"CONFLICT (distinct modes)",
                 b"CONFLICT (file/directory)", b"CONFLICT (distinct types)"}
    kinds = {kind for kind, _ in conflicts}
    if not kinds or kinds - supported:
        raise SyncError("Unsupported conflict; manual review required: " + ascii(sorted(kinds)))
    keep = set()
    for kind, names in conflicts:
        if kind != b"CONFLICT (rename/rename)":
            continue
        if len(names) != 3 or len(set(names)) != 3:
            raise SyncError("Ambiguous rename paths; manual review required")
        _, fork_name, upstream_name = names
        # Git reports the original, fork destination and upstream destination.
        # For a one-to-two rename, ort writes the merged blob at both destinations.
        # Verify ownership and the merged entries before dropping the fork name.
        merged = rename_blobs(git, tree, names)
        if (rename_blobs(git, base, names).keys() != {fork_name}
                or rename_blobs(git, source, names).keys() != {upstream_name}
                or merged.keys() != {fork_name, upstream_name}
                or merged[fork_name] != merged[upstream_name]):
            raise SyncError("Ambiguous rename ownership or content; manual review required")
        keep.add(upstream_name)
    # Replace only the unresolved structural paths. The favored merge already
    # preserved clean edits elsewhere, including independent hunks in text files.
    git.run("read-tree", tree)
    removals = set()
    additions = bytearray()
    for name in sorted(paths - keep):
        path = os.fsdecode(name)
        entry = git.run("ls-tree", "-z", source, "--", path).stdout
        if entry:
            _mode, kind, _oid = entry.split(b"\t", 1)[0].split()
            if kind == b"tree":
                # Upstream kept the directory. Leave its cleanly merged children
                # intact; the relocated conflicting file is a separate path.
                continue
            if kind != b"blob" or entry.split(b"\t", 1)[1] != name + b"\0":
                raise SyncError("Structural conflict includes a submodule; manual review required")
            additions.extend(entry.replace(b" blob ", b" ", 1))
        elif git.run("ls-tree", "-z", tree, "--", path).stdout.partition(b" ")[2].startswith(b"tree "):
            raise SyncError("Ambiguous structural removal of a directory; manual review required")
        # When upstream kept a file, its fork-side directory cannot coexist with it.
        # Enumerate every displaced leaf in the evidence, including unusual filenames.
        leaves = git.run("ls-tree", "-r", "-z", "--name-only", tree, "--", path).stdout
        removals.update(filter(None, leaves.split(b"\0")))
    updates = b"".join(b"0 " + b"0" * len(source) + b"\t" + name + b"\0" for name in sorted(removals))
    git.run("update-index", "-z", "--index-info", data=updates + additions)
    return git.sha("write-tree"), removals


def merge_commit(git, tree, base, source):
    # Stable identities and timestamps make retries produce the same object.
    stamp = max(int(git.sha("show", "-s", "--format=%ct", oid)) for oid in (base, source))
    date = f"@{stamp} +0000"
    msg = f"{SUBJECT}\n\nFork-base: {base}\nUpstream: {source}\n"
    return git.run("commit-tree", tree, "-p", base, "-p", source, data=msg.encode(),
                   env={"GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date}).stdout.decode().strip()


def plan(git, base, source):
    if git.ancestor(source, base):
        return "included", base, set()
    if git.ancestor(base, source):
        return "fast-forward", source, set()
    unresolved, paths, original = merge_tree(git, base, source)
    if not paths:
        return "clean merge", merge_commit(git, unresolved, base, source), set()
    tree, remaining, conflicts = merge_tree(git, base, source, favor=True)
    if remaining:
        tree, displaced = resolve_structural(git, tree, remaining, conflicts, base, source)
        paths.update(displaced)
    recorded = {path for _, names in original for path in names}
    original.extend((b"Conflict path", [path]) for path in sorted(paths - recorded))
    return "review", merge_commit(git, tree, base, source), (unresolved, original)


def generated_tip(git, tip):
    # Keep a maintainer's manual commits, even when they were added to our branch.
    parents = git.sha("show", "-s", "--format=%P", tip).split()
    return len(parents) == 2 and merge_commit(git, git.sha("rev-parse", tip + "^{tree}"), *parents) == tip


# Report only evidence from pinned objects. Treat source text as literal Markdown code.
TICKET = re.compile(r"\bOMA-[1-9][0-9]*\b")
FACTORY_PROJECT = "56023686-6d7c-48be-8551-dc681cc93018"
BODY_LIMIT = 65000


def literal(value):
    return "\n".join("    " + line for line in value.splitlines())


def read_json(host, path, token, payload=None):
    conn = http.client.HTTPSConnection(host, timeout=5)
    try:
        headers = {"Authorization": token, "User-Agent": "factory-sync", "Content-Type": "application/json"}
        conn.request("POST" if payload else "GET", path, json.dumps(payload) if payload else None, headers)
        response = conn.getresponse()
        if response.status != 200:
            return None
        return json.load(response)
    except (OSError, ValueError, http.client.HTTPException):
        return None
    finally:
        conn.close()


def linear_criteria(ticket, token):
    query = """query($id: String!) {
      issue(id: $id) { identifier title description url project { id } }
    }"""
    result = read_json("api.linear.app", "/graphql", token,
                       {"query": query, "variables": {"id": ticket}})
    issue = ((result or {}).get("data") or {}).get("issue") or {}
    if (issue.get("identifier") != ticket or (issue.get("project") or {}).get("id") != FACTORY_PROJECT
            or not re.fullmatch(r"https://linear\.app/[\w/-]+", issue.get("url", ""))):
        return ""
    lines = []
    active = False
    for line in (issue.get("description") or "").splitlines():
        if line.startswith("#"):
            active = line.strip("# ").casefold() == "acceptance criteria"
        elif active and line.strip():
            lines.append(line)
    criteria = "\n".join(lines) or "No acceptance criteria section found."
    return f"[{ticket}]({issue['url']}) — criteria to check\n\n" + literal(issue["title"] + "\n" + criteria)


def changed_fork_lines(git, candidate, paths):
    # Use the first parent's line numbers. Renames/deletions use path history
    # below because a disappearing path alone does not prove its text was lost.
    owners = {}
    for path in paths:
        patch = git.run("diff", "--no-ext-diff", "--no-textconv", "--diff-filter=M",
                        "--unified=0", candidate.base, candidate.target, "--", path).stdout
        if not patch or b"Binary files " in patch:
            continue
        ranges = re.findall(rb"^@@ -(\d+)(?:,(\d+))? \+", patch, re.M)
        for start, count in ranges[:12]:
            length = int(count or b"1")
            if not length:
                continue
            first = int(start)
            last = first + min(length, 100) - 1
            blame = git.run("blame", "--porcelain", "-L", f"{first},{last}", candidate.base,
                            "--", path, allowed=(0, 128))
            if blame.returncode == 0:
                for oid in re.findall(rb"^([0-9a-f]{40}) \d+ \d+(?: \d+)?$", blame.stdout, re.M):
                    owners.setdefault(oid.decode(), set()).add((path, first, last))
    return owners


def history_evidence(git, candidate, paths, github, pulls_cache):
    commits = git.sha("log", "--full-history", "--format=%H", candidate.base,
                      "^" + candidate.source, "--", *paths).splitlines()
    owners = changed_fork_lines(git, candidate, paths)
    commits.sort(key=lambda oid: oid not in owners)
    sources = []
    tickets = set()
    for oid in commits:
        message = git.run("show", "-s", "--format=%B", oid).stdout.decode(errors="replace")
        ids = set(TICKET.findall(message))
        if oid not in pulls_cache and len(pulls_cache) < 25:
            pulls_cache[oid] = github.related_pulls(oid)
        references = [f"[{oid[:10]}](https://github.com/{github.repo}/commit/{oid})"]
        for path, first, last in sorted(owners.get(oid, ())):
            location = json.dumps(os.fsdecode(path)) + f" lines {first}–{last}"
            references.append("\n\n" + literal("Touched changed fork lines within " + location) + "\n\n")
        if ids:
            references.append("commit mentions " + ", ".join(sorted(ids)))
        for pr in pulls_cache.get(oid, []):
            found = set(TICKET.findall((pr.get("title") or "") + "\n" + (pr.get("body") or "")))
            if found:
                ids.update(found)
                number = int(pr["number"])
                references.append(f"[#{number}](https://github.com/{github.repo}/pull/{number}) mentions "
                                  + ", ".join(sorted(found)))
        sources.append(" ".join(references))
        tickets.update(ids)
    if any(oid not in pulls_cache for oid in commits):
        sources.append("Associated PR lookup limited to 25 fork commits in this report.")
    return sources, tickets


def conflict_excerpt(git, unresolved, path, base, source):
    # Git labels conflict markers with the input revisions. Read only regular
    # blobs from the original merge tree (renames may add a path to the label).
    entry = git.run("ls-tree", "-z", unresolved, "--", path).stdout.split(b"\t", 1)[0].split()
    if len(entry) != 3 or entry[0] not in (b"100644", b"100755"):
        return ""
    if int(git.sha("cat-file", "-s", entry[2])) > 2_000_000:
        return ""
    blob = git.run("cat-file", "blob", entry[2]).stdout
    if b"\0" in blob:
        return ""
    hunks = []
    current = []
    for line in blob.splitlines():
        if re.match(rb"^<{7,} " + base.encode() + rb"(?:$|:)", line):
            current = [b"Fork side"]
        elif current:
            if re.fullmatch(rb"={7,}", line):
                current.append(b"Upstream side")
            elif re.match(rb"^>{7,} " + source.encode() + rb"(?:$|:)", line):
                hunks.append(b"\n".join(current))
                current = []
            else:
                current.append(line)
    if not hunks:
        return ""
    excerpt = b"\n\n".join(hunks).decode("utf-8", "backslashreplace")
    return literal(excerpt[:2200] + ("\n[excerpt shortened]" if len(excerpt) > 2200 else ""))


def report_patch(git, before, after, paths):
    data = git.run("diff", "--no-color", "--no-ext-diff", "--no-textconv", "--find-renames",
                   "--unified=1", before, after, "--", *paths).stdout
    if not data:
        return "Same entries and content at these paths."
    value = data.decode("utf-8", "backslashreplace")
    preview = value[:2200].rstrip()
    if len(value) > 2200:
        preview += "\n[excerpt shortened]"
    return literal(preview)


def conflict_report(git, candidate, records, github):
    base, source, target = candidate.base, candidate.source, candidate.target
    common = git.sha("merge-base", "--all", base, source).splitlines()
    compare = f"https://github.com/{github.repo}/compare/{base}...{target}"
    groups = {}
    unresolved, conflicts = records
    for kind, related in conflicts:
        groups.setdefault(tuple(sorted(set(related))), set()).add(kind.decode("ascii", "replace"))
    summaries = []
    details = []
    pulls_cache = {}
    criteria_cache = {}
    token = os.environ.get("LINEAR_READ_TOKEN")
    private = bool(token and github.is_private())
    for paths, kinds in sorted(groups.items()):
        names = ", ".join(json.dumps(os.fsdecode(path), ensure_ascii=True) for path in paths)
        entries = []
        for path in paths:
            def entry(rev):
                return git.run("ls-tree", rev, "--", path).stdout.partition(b"\t")[0]
            fork, upstream, proposed = (entry(rev) for rev in (base, source, target))
            if not proposed:
                outcome = "removed" if fork else "absent"
            elif proposed == fork:
                outcome = "fork entry retained"
            elif proposed == upstream:
                outcome = "upstream entry replaces fork entry" if fork else "upstream entry added"
            else:
                outcome = "combined entry"
            entries.append(json.dumps(os.fsdecode(path), ensure_ascii=True) + " — " + outcome)
        summaries.append(literal("; ".join(sorted(kinds)) + "\n" + "\n".join(entries)))
        sections = [literal(names)]
        for path in paths:
            excerpt = conflict_excerpt(git, unresolved, path, base, source)
            if excerpt:
                sections.append("Overlapping lines in the original merge\n\n" + excerpt)
        if len(common) == 1:
            for label, tip in (("Fork edits", base), ("Upstream edits", source)):
                sections.append(label + "\n\n" + report_patch(git, common[0], tip, paths))
        else:
            sections.append("Multiple merge bases. Inspect parent histories for the original edits.")
        sections.append("What merging changes on the fork\n\n" + report_patch(git, base, target, paths))
        sections.append("Candidate differences from upstream (including surviving fork edits)\n\n"
                        + report_patch(git, source, target, paths))
        sources, tickets = history_evidence(git, candidate, paths, github, pulls_cache)
        sections.append("Fork commits touching these paths\n\n" + ("\n\n".join(sources) or "None identified."))
        for ticket in sorted(tickets):
            if private and ticket not in criteria_cache:
                criteria_cache[ticket] = linear_criteria(ticket, token)
            if criteria_cache.get(ticket):
                sections.append(criteria_cache[ticket])
            elif private:
                sections.append(f"{ticket}: Swarm Factory criteria unavailable.")
        sections.append("Factory impact needs review. Check whether the proposed edits preserve the linked criteria."
                        if tickets else "Factory impact needs review. No linked OMA issue identified.")
        details.append("\n\n".join(sections))
    header = (f"{MARKER}\nGit found overlapping edits. Review the upstream-favored resolution before merging.\n\n"
              f"Fork `{base}` · upstream `{source}` · candidate `{target}`. "
              f"[Inspect all proposed fork changes]({compare}). Merge with a merge commit to retain upstream ancestry.\n\n")
    body = header + "\n\n".join(summaries)
    omitted = "\n\nAdditional detail omitted for size. Use the pinned comparison above."
    if len((body + omitted).encode()) > BODY_LIMIT:
        names = sorted({path for paths in groups for path in paths})
        body = header + "Conflicted paths\n\n" + literal("\n".join(json.dumps(os.fsdecode(path)) for path in names))
    if len((body + omitted).encode()) > BODY_LIMIT:
        raise SyncError("The complete path summary exceeds the GitHub PR body limit; manual review required")
    for detail in details:
        addition = "\n\n---\n\n" + detail
        if len((body + addition + omitted).encode()) > BODY_LIMIT:
            return body + omitted
        body += addition
    return body


def ci_failure_report(git, candidate, github):
    base, source, target = candidate.base, candidate.source, candidate.target
    compare = f"https://github.com/{github.repo}/compare/{base}...{target}"
    run_id = os.environ.get("GITHUB_RUN_ID", "")
    checks = (f"[Failing checks](https://github.com/{github.repo}/actions/runs/{run_id}). "
              if run_id else "The failing checks are in this sync workflow run. ")
    body = (f"{MARKER}\nThe candidate merged without Git conflicts, but its CI checks failed, so this "
            f"sync parked it on `{REVIEW}` for review and left `{BASE}` untouched.\n\n"
            f"Fork `{base}` · upstream `{source}` · candidate `{target}`. "
            f"[Inspect all proposed fork changes]({compare}). {checks}"
            "Repair upstream or finish the repair on this PR with the managed marker intact. "
            "Manual edits pause sync until merged. Use a merge commit to retain upstream ancestry.\n\n"
            f"What merging changes on the fork\n\n{report_patch(git, base, target, [])}")
    if len(body.encode()) > BODY_LIMIT:
        raise SyncError("The candidate report exceeds the GitHub PR body limit; manual review required")
    return body


class GitHub:
    def __init__(self, repo):
        self.repo = repo

    def api(self, endpoint, payload=None, method="GET"):
        args = ["gh", "api", "--method", method, f"repos/{self.repo}/pulls{endpoint}"]
        if payload is not None:
            args.extend(["--input", "-"])
        proc = subprocess.run(args, input=json.dumps(payload) if payload is not None else None,
                              capture_output=True, text=True, env={"PATH": os.environ["PATH"],
                              "HOME": str(Path.home()), "GH_TOKEN": os.environ["GH_TOKEN"],
                              "GH_HOST": "github.com", "GH_PROMPT_DISABLED": "1"})
        if proc.returncode:
            raise SyncError("GitHub pull request API rejected " + method + ": " + ascii(proc.stderr)[:1000])
        return json.loads(proc.stdout)

    def metadata(self, suffix=""):
        token = os.environ.get("GH_TOKEN")
        if token:
            return read_json("api.github.com", f"/repos/{self.repo}{suffix}", "Bearer " + token)

    def is_private(self):
        return (self.metadata() or {}).get("visibility") == "private"

    def related_pulls(self, oid):
        return self.metadata("/commits/" + oid + "/pulls?per_page=100") or []

    def matching(self, state, **filters):
        query = {"state": state, "sort": "updated", "direction": "desc", "per_page": 100, **filters}
        rows = []
        seen = set()
        for page in range(1, 11):
            if page > 1:
                query["page"] = page
            batch = self.api("?" + urlencode(query))
            if not isinstance(batch, list) or len(batch) > query["per_page"]:
                raise SyncError("Invalid pull request list; inspect before retrying")
            for row in batch:
                number = row.get("number") if isinstance(row, dict) else None
                if type(number) is not int or number <= 0 or number in seen:
                    raise SyncError("Invalid or repeated PR identity; rerun with stable history")
                if row.get("state", state) != state or (state == "open" and row.get("merged_at") is not None):
                    raise SyncError("PR state changed during lookup; rerun")
                if state == "closed":
                    try:
                        valid = (row["head"]["ref"] == REVIEW and OID.fullmatch(row["head"]["sha"])
                                 and row["head"]["repo"]["full_name"] == self.repo
                                 and row["base"]["repo"]["full_name"] == self.repo
                                 and isinstance(row["base"]["ref"], str)
                                 and (row["body"] is None or isinstance(row["body"], str))
                                 and (row["merged_at"] is None or
                                      (isinstance(row["merged_at"], str) and row["merged_at"])))
                    except (KeyError, TypeError):
                        valid = False
                    if not valid:
                        raise SyncError("Invalid closed review PR evidence; inspect before retrying")
                seen.add(number)
            rows.extend(batch)
            if len(batch) < 100 or state == "open":
                return rows  # Multiple open results always refuse.
        raise SyncError("Review PR history incomplete after ten pages; inspect before retrying")

    def managed(self, pr, tip):
        try:
            valid = (pr["head"]["repo"]["full_name"] == self.repo
                     and pr["head"]["ref"] == REVIEW and pr["head"]["sha"] == tip
                     and pr["base"]["repo"]["full_name"] == self.repo
                     and pr["base"]["ref"] == BASE
                     and isinstance(pr["body"], str) and pr["body"].startswith(MARKER + "\n"))
        except (KeyError, TypeError):
            valid = False
        if not valid:
            raise SyncError("Matching PR is unmanaged; inspect before retrying")

    def current(self):
        rows = self.matching("open", base=BASE, head=self.repo.split("/")[0] + ":" + REVIEW, per_page=2)
        if len(rows) > 1:
            raise SyncError("Expected at most one open review PR; inspect before retrying")
        return rows[0] if rows else None

    def active_review(self, tip, observed):
        owner = self.repo.split("/", 1)[0]
        heads = self.matching("open", head=f"{owner}:{REVIEW}")
        if self.matching("open", base=REVIEW):
            raise SyncError("The review branch is the base of an active pull request; resolve it before retrying")
        if len(heads) > 1:
            raise SyncError("More than one active pull request uses the review branch; inspect before retrying")
        current = heads[0] if heads else None
        if current:
            if not tip:
                raise SyncError("The review branch is missing while its pull request is active; inspect before retrying")
            self.managed(current, tip)
        if observed is not None:
            self.managed(observed, tip)
        # A list response can lag a maintainer edit even at the same head SHA.
        if ReviewState(observed, None, None).pin() != ReviewState(current, None, None).pin():
            raise SyncError("Review pull request changed while planning; rerun")
        return current

    def review_state(self, git, base, tip, *, published_tip=None) -> ReviewState:
        # After a review push the active head follows our new tip. The historical
        # proof still belongs to the exact old tip that we displaced.
        observed = self.current()
        owner = self.repo.split("/", 1)[0]
        closed = self.matching("closed", head=f"{owner}:{REVIEW}") if observed is None else []
        current = self.active_review(published_tip or tip, observed)
        if current:
            if not generated_tip(git, published_tip or tip):
                raise SyncError("The active review branch contains manual changes; finish review before retrying")
            return ReviewState(current, None, None)

        latest = next((pr for pr in closed if pr["base"]["ref"] == BASE), None)
        if not tip or generated_tip(git, tip):
            return ReviewState(None, None, latest)
        if not git.ancestor(tip, base):
            raise SyncError("The inactive review branch is neither a generated candidate nor merged into the pinned base")
        merged = [pr for pr in closed if pr["head"]["sha"] == tip]
        if len(merged) != 1:
            raise SyncError("The inactive review branch is unmanaged or has ambiguous merge ownership; inspect before retrying")
        pr = merged[0]
        self.managed(pr, tip)
        merge = pr.get("merge_commit_sha")
        if not pr.get("merged_at") or not isinstance(merge, str) or not OID.fullmatch(merge):
            raise SyncError("The inactive review pull request was not merged with its recorded tip; inspect before retrying")
        if not git.ancestor(tip, merge) or not git.ancestor(merge, base):
            raise SyncError("The pinned base does not retain the exact review tip through its merge; inspect before retrying")
        return ReviewState(None, pr, latest)

    def publication(self, state, review):
        if state.active:
            return "update", state.active["number"]
        closed = state.latest
        if closed:
            self.managed(closed, closed["head"]["sha"])
            if not closed["merged_at"]:
                if closed["head"]["sha"] != review:
                    raise SyncError("Closed review PR belongs to a different tip; verify the parked commit and "
                                    "reconcile the PR manually without moving the branch")
                return "reopen", closed["number"]
        return "create", None

    def reopen(self, git, base, tip, closed):
        # Keep a denied reopen retryable at the exact closed head. Do not
        # advertise the new candidate until its branch update has succeeded.
        expected = ReviewState(closed, None, None).pin()
        self.api(f"/{closed['number']}", {"state": "open"}, "PATCH")
        if self.review_state(git, base, tip).pin() != expected:
            raise SyncError("Review PR changed during reopen; inspect before retrying")
        return expected

    def publish(self, action, old_pr, body, expected, title):
        operation, number = action
        if operation == "create":
            created = self.api("", {"base": BASE, "head": REVIEW, "title": title, "body": body}, "POST")
            number = created["number"]
        elif operation != "update":
            raise SyncError("Expected an open review PR before publication")
        elif old_pr["body"] != body or old_pr["title"] != title:
            self.api(f"/{number}", {"title": title, "body": body}, "PATCH")
        current = self.active_review(expected, self.current())
        if not current or current["number"] != number or current["body"] != body or current["title"] != title:
            raise SyncError("Review PR changed during publication; inspect and rerun")
        print(current["html_url"])

    def close(self, pr):
        self.api(f"/{pr['number']}", {"state": "closed"}, "PATCH")


def fetch_inputs(git, origin, upstream, check_driver):
    base, review = git.refs(origin)
    source, _ = git.refs(upstream)
    git.fetch(origin, BASE, base)
    if check_driver:
        check_driver(git, base)
    git.fetch(upstream, BASE, source)
    return base, source, review


def collect_plan(git, origin, upstream, prs, check_driver):
    base, source, review = fetch_inputs(git, origin, upstream, check_driver)
    mode, target, paths = plan(git, base, source)
    if review:
        git.fetch(origin, REVIEW, review)
    state = prs.review_state(git, base, review)
    return SyncPlan(mode, base, source, target, review or "", state.pin()), state, paths


def verify_refs(git, origin, upstream, candidate):
    expected = (candidate.base, candidate.review or None)
    if git.refs(origin) != expected:
        raise SyncError("Fork or review branch moved while planning; rerun")
    if git.refs(upstream)[0] != candidate.source:
        raise SyncError("Upstream branch moved while planning; rerun")
    # A maintainer may push during the upstream lookup. Finish on the fork
    # because PR edits have no Git lease. The reads cannot be atomic.
    if git.refs(origin) != expected:
        raise SyncError("Fork or review branch moved during upstream check; rerun")


def prepare(git, origin, upstream, prs, bundle, check_driver=None):
    candidate, _, _ = collect_plan(git, origin, upstream, prs, check_driver)
    verify_refs(git, origin, upstream, candidate)
    if os.path.lexists(bundle):
        raise SyncError("Candidate bundle output already exists; rerun with a fresh path")
    if candidate.mode in DIRECT_MODES:
        git.run("update-ref", CANDIDATE_REF, candidate.target)
        git.run("bundle", "create", str(bundle.resolve()), CANDIDATE_REF)
    return candidate


def apply(git, origin, upstream, prs, expected, check_driver=None, ci_result=None):
    candidate, state, records = collect_plan(git, origin, upstream, prs, check_driver)
    if candidate != expected:
        changed = [field for field in candidate._fields if getattr(candidate, field) != getattr(expected, field)]
        raise SyncError("Sync plan changed since prepare (" + ", ".join(changed) + "); rerun")
    mode, base, source, target, review, lifecycle = candidate
    review = review or None
    verify_refs(git, origin, upstream, candidate)
    ci = ci_result if ci_result is not None else os.environ.get("CANDIDATE_CI_RESULT", "skipped")
    if ci not in {"success", "failure", "skipped"}:
        raise SyncError("Candidate CI result must be success, failure or skipped, not " + ascii(ci))
    if mode in DIRECT_MODES and ci == "skipped":
        raise SyncError("Candidate CI did not finish; refusing to apply without its result")
    parked = mode in DIRECT_MODES and ci == "failure"
    print(("candidate CI failed; parked: " if parked else "") + f"{mode}: fork={base} upstream={source} "
          f"candidate={target}", flush=True)
    if parked or mode == "review":
        # A fast-forward candidate is not a merge commit, so park a deterministic
        # two-parent merge of the fork base and upstream whose tree matches upstream.
        # Reruns recompute the same tip and generated_tip keeps validating it.
        tip = merge_commit(git, git.sha("rev-parse", source + "^{tree}"), base, source) \
            if parked and mode == "fast-forward" else target
        title = FAILURE_TITLE if parked else REVIEW_TITLE
        body = ci_failure_report(git, candidate, prs) if parked else conflict_report(git, candidate, records, prs)
        action = prs.publication(state, review)
        # Git leases cannot cover PR metadata. Recheck after the potentially
        # slow report and again across the Git/API boundary before any PR edit.
        refreshed = prs.review_state(git, base, review)
        if refreshed.pin() != lifecycle or prs.publication(refreshed, review) != action:
            raise SyncError("Review PR changed during reporting; rerun")
        verify_refs(git, origin, upstream, candidate)
        if action[0] == "reopen":
            lifecycle = prs.reopen(git, base, review, refreshed.latest)
            action = "update", action[1]
            verify_refs(git, origin, upstream, candidate)
        if tip != review:
            git.push(origin, REVIEW, tip, review)
        live = prs.review_state(git, base, review, published_tip=tip)
        if live.pin() != lifecycle or prs.publication(live, review) != action:
            raise SyncError("Review PR changed before publication; inspect and rerun")
        verify_refs(git, origin, upstream, candidate._replace(review=tip))
        prs.publish(action, live.active, body, tip, title)
        if git.refs(origin) != (base, tip):
            raise SyncError("Fork or review branch moved during PR publication; rerun")
    else:
        if prs.review_state(git, base, review).pin() != lifecycle:
            raise SyncError("Review PR changed before completion; rerun")
        verify_refs(git, origin, upstream, candidate)
        if target != base:
            git.push(origin, BASE, target, base)
        if git.refs(origin) != (target, review):
            raise SyncError("Fork or review branch moved before completion; rerun")
        if state.active:
            current = prs.active_review(review, prs.current())
            if current:
                if ReviewState(current, None, None).pin() != lifecycle:
                    raise SyncError("Review PR changed; inspect before closing")
                verify_refs(git, origin, upstream, candidate._replace(base=target))
                prs.close(current)
    return mode


def verify_driver(git, base):
    # The workflow fetched the script at its event SHA. A delayed run may use a
    # newer fork base only while its trusted automation and validation policy match.
    event = os.environ.get("GITHUB_SHA", "")
    if not OID.fullmatch(event) or not git.ancestor(event, base):
        raise SyncError("Expected the trusted event revision in the fork default branch history")
    for path in (SCRIPT, WORKFLOW, VALIDATION_WORKFLOW):
        entry = git.run("ls-tree", event, "--", path).stdout
        if (not entry.startswith((b"100644 blob ", b"100755 blob "))
                or entry != git.run("ls-tree", base, "--", path).stdout):
            raise SyncError(f"Sync automation changed since this run was queued ({path}); use a new run")


def expected_plan():
    try:
        expected = SyncPlan(*(os.environ["EXPECTED_" + field.upper()] for field in SyncPlan._fields))
    except KeyError as exc:
        raise SyncError(f"Missing prepared plan field: {exc.args[0]}") from exc
    if (expected.mode not in MODES or any(not OID.fullmatch(oid)
                                        for oid in (expected.base, expected.source, expected.target))
            or (expected.review and not OID.fullmatch(expected.review))
            or not re.fullmatch(r"none|[0-9a-f]{64}", expected.lifecycle)):
        raise SyncError("Invalid prepared sync plan")
    return expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("prepare").add_argument("bundle", type=Path)
    actions.add_parser("apply")
    actions.add_parser("verify-upstream")
    args = parser.parse_args()

    repo = os.environ["GITHUB_REPOSITORY"]
    if repo != FORK or os.environ.get("GITHUB_REF") != f"refs/heads/{BASE}":
        raise SyncError("This workflow must run on the intended fork default branch")
    origin = Remote(f"https://github.com/{repo}.git", os.environ["GH_TOKEN"])
    source = Remote("https://github.com/JonCooperWorks/dyson.git")
    with tempfile.TemporaryDirectory() as directory:
        git = Git(directory)
        if args.action == "prepare":
            with open(os.environ["GITHUB_OUTPUT"], "a") as outputs:
                candidate = prepare(git, origin, source, GitHub(repo), args.bundle, verify_driver)
                for field, value in candidate._asdict().items():
                    print(f"{field}={value}", file=outputs)
        elif args.action == "apply":
            apply(git, origin, source, GitHub(repo), expected_plan(), verify_driver,
                  os.environ.get("CANDIDATE_CI_RESULT", "skipped"))
        else:
            _, tip, _ = fetch_inputs(git, origin, source, verify_driver)
            print(f"Verified readable upstream {BASE} at {tip}")


if __name__ == "__main__":
    try:
        main()
    except (SyncError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
