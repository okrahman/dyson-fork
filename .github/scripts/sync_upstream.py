"""Daily fork sync. Only Git objects enter the merge, never an upstream worktree."""
import argparse
import base64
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
    tree, paths, _ = merge_tree(git, base, source)
    if not paths:
        return "clean merge", merge_commit(git, tree, base, source), set()
    tree, remaining, conflicts = merge_tree(git, base, source, favor=True)
    if remaining:
        tree, displaced = resolve_structural(git, tree, remaining, conflicts, base, source)
        paths.update(displaced)
    return "review", merge_commit(git, tree, base, source), paths


def check_review_tip(git, tip):
    # Keep a maintainer's manual commits, even when they were added to our branch.
    parents = git.sha("show", "-s", "--format=%P", tip).split()
    if len(parents) != 2 or merge_commit(git, git.sha("rev-parse", tip + "^{tree}"), *parents) != tip:
        raise SyncError("Review branch contains an unmanaged commit; inspect it before retrying")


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

    def find(self, state):
        query = urlencode({"state": state, "base": BASE, "head": self.repo.split("/")[0] + ":" + REVIEW,
                           "sort": "updated", "direction": "desc", "per_page": 2 if state == "open" else 1})
        rows = self.api("?" + query)
        if not rows:
            return None
        if len(rows) != 1:
            raise SyncError("More than one review PR matches; inspect before retrying")
        pr = rows[0]
        if (pr["head"]["repo"]["full_name"] != self.repo or pr["head"]["ref"] != REVIEW
                or pr["base"]["repo"]["full_name"] != self.repo or pr["base"]["ref"] != BASE
                or not (pr["body"] or "").startswith(MARKER + "\n")):
            raise SyncError("Matching PR is unmanaged; inspect before retrying")
        return pr

    def current(self):
        return self.find("open")

    def publish(self, old_pr, body, expected):
        title = "Sync upstream changes (conflicts resolved for review)"
        if old_pr is None:
            closed = self.find("closed")
            if closed and not closed["merged_at"]:
                self.api(f"/{closed['number']}", {"state": "open", "title": title, "body": body}, "PATCH")
            else:
                self.api("", {"base": BASE, "head": REVIEW, "title": title, "body": body}, "POST")
        elif old_pr["body"] != body or old_pr["title"] != title:
            self.api(f"/{old_pr['number']}", {"title": title, "body": body}, "PATCH")
        current = self.current()
        if not current or current["head"]["sha"] != expected or current["body"] != body:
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
        check_review_tip(git, review)
    previous = prs.current()
    if previous and previous["head"]["sha"] != review:
        raise SyncError("Review PR head changed; rerun")
    body = (f"{MARKER}\nUpstream `{source}` into fork base `{base}`. "
            "Merge this PR with a merge commit to retain upstream ancestry.\n\n"
            "Resolved paths (upstream wins conflicts):\n\n")
    body += "".join("    " + json.dumps(os.fsdecode(path), ensure_ascii=True) + "\n"
                    for path in sorted(paths))
    if len(body.encode()) > 65000:
        raise SyncError("The complete path list exceeds the GitHub PR body limit; manual review required")
    return SyncPlan(mode, base, source, target, review or ""), previous, body


def verify_refs(git, origin, upstream, candidate):
    if git.refs(origin) != (candidate.base, candidate.review or None):
        raise SyncError("Fork or review branch moved while planning; rerun")
    if git.refs(upstream)[0] != candidate.source:
        raise SyncError("Upstream branch moved while planning; rerun")


def prepare(git, origin, upstream, prs, bundle, check_driver=None):
    candidate, _, _ = collect_plan(git, origin, upstream, prs, check_driver)
    verify_refs(git, origin, upstream, candidate)
    if os.path.lexists(bundle):
        raise SyncError("Candidate bundle output already exists; rerun with a fresh path")
    if candidate.mode in DIRECT_MODES:
        git.run("update-ref", CANDIDATE_REF, candidate.target)
        git.run("bundle", "create", str(bundle.resolve()), CANDIDATE_REF)
    return candidate


def apply(git, origin, upstream, prs, expected, check_driver=None):
    candidate, previous, body = collect_plan(git, origin, upstream, prs, check_driver)
    if candidate != expected:
        changed = [field for field in candidate._fields if getattr(candidate, field) != getattr(expected, field)]
        raise SyncError("Sync plan changed since prepare (" + ", ".join(changed) + "); rerun")
    mode, base, source, target, review = candidate
    review = review or None
    verify_refs(git, origin, upstream, candidate)
    print(f"{mode}: fork={base} upstream={source} candidate={target}", flush=True)
    if mode == "review":
        if target != review:
            git.push(origin, REVIEW, target, review)
        if git.refs(origin) != (base, target):
            raise SyncError("Fork or review branch moved before PR publication; rerun")
        prs.publish(previous, body, target)
        if git.refs(origin) != (base, target):
            raise SyncError("Fork or review branch moved during PR publication; rerun")
    else:
        if target != base:
            git.push(origin, BASE, target, base)
        if git.refs(origin) != (target, review):
            raise SyncError("Fork or review branch moved before completion; rerun")
        if previous:
            current = prs.current()
            if current:
                if (current["number"], current["head"]["sha"]) != (previous["number"], review):
                    raise SyncError("Review PR changed; inspect before closing")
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
            or (expected.review and not OID.fullmatch(expected.review))):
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
            apply(git, origin, source, GitHub(repo), expected_plan(), verify_driver)
        else:
            _, tip, _ = fetch_inputs(git, origin, source, verify_driver)
            print(f"Verified readable upstream {BASE} at {tip}")


if __name__ == "__main__":
    try:
        main()
    except (SyncError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
