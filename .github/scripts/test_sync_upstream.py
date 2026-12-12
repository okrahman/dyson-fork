"""Run directly with Python 3. Only disposable local Git remotes are used."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

from sync_upstream import (BASE, FACTORY_PROJECT, FAILURE_TITLE, CANDIDATE_REF, FORK, MARKER, REVIEW, SCRIPT, VALIDATION_WORKFLOW, WORKFLOW, Git, GitHub,
                           Remote, SyncError, apply, expected_plan, main, prepare, verify_driver)


def cmd(cwd, *args):
    return subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "-c", "user.name=Tester",
                           "-c", "user.email=test@example.invalid", "-C", str(cwd), *args],
                          capture_output=True, check=True).stdout


class Pulls:
    def __init__(self):
        self.row = None
        self.closed = None
        self.next_number = 1
        self.url = "https://example.invalid/review"
        self.method = []
        self.other = []
        self.history = []

    def current(self):
        if self.row:
            self.row["head"]["sha"] = self.git.refs(self.origin)[1]
        return self.row

    # Exercise the production find/update/create/verify logic with an in-memory HTTP transport.
    def api(self, endpoint, payload=None, method="GET"):
        if method == "GET":
            query = parse_qs(urlsplit(endpoint).query)
            if query.get("state") == ["closed"]:
                rows = self.history + ([self.closed] if self.closed else [])
            else:
                rows = ([self.current()] if self.row else []) + self.other
            if "head" in query:
                owner, ref = query["head"][0].split(":", 1)
                rows = [row for row in rows if row["head"]["ref"] == ref
                        and row["head"]["repo"]["full_name"].split("/", 1)[0] == owner]
            if "base" in query:
                rows = [row for row in rows if row["base"]["ref"] == query["base"][0]]
            size = int(query["per_page"][0])
            start = (int(query.get("page", ["1"])[0]) - 1) * size
            return rows[start:start + size]
        self.method.append(method)
        if method == "POST":
            assert self.row is None
            self.row = {"number": self.next_number, "merged_at": None, "html_url": self.url,
                        "head": {"sha": None, "ref": REVIEW, "repo": {"full_name": self.repo}},
                        "base": {"ref": BASE, "repo": {"full_name": self.repo}}}
            self.next_number += 1
        if payload.get("state") == "closed":
            self.closed, self.row = self.row, None
        else:
            if payload.get("state") == "open":
                self.row, self.closed = self.closed, None
            self.row.update({k: payload[k] for k in ("title", "body") if k in payload})
        return self.row


class ForkSync(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.work = self.root / "fixture"
        self.up = self.root / "upstream.git"
        self.fork = self.root / "fork.git"
        for bare in (self.up, self.fork):
            cmd(self.root, "init", "--bare", "--template=", "-b", BASE, str(bare))
        cmd(self.root, "init", "--template=", "-b", BASE, str(self.work))
        self.put("shared", "initial\n")
        self.put("lines", "base\n" + "gap\n" * 10 + "base\n")
        self.put("old", "renamed content\n" * 12)
        self.put("binary", b"one\x00")
        self.commit("base")
        for dest in (self.fork, self.up):
            cmd(self.work, "push", str(dest), "HEAD:master")
        cmd(self.work, "branch", "upstream")
        self.git = Git(self.root)
        self.origin = Remote(str(self.fork))
        self.upstream = Remote(str(self.up))
        self.prs = GitHub("owner/fork")
        self.prs.metadata = lambda suffix="": [] if suffix else None
        self.api = Pulls()
        self.api.git, self.api.origin, self.api.repo = self.git, self.origin, self.prs.repo
        self.prs.api = self.api.api

    def put(self, path, data):
        file = self.work / path
        file.parent.mkdir(exist_ok=True, parents=True)
        file.write_bytes(data if isinstance(data, bytes) else data.encode())

    def commit(self, message):
        cmd(self.work, "add", "-A")
        cmd(self.work, "commit", "-qm", message)
        return cmd(self.work, "rev-parse", "HEAD").decode().strip()

    def change(self, dest, changes):
        cmd(self.work, "switch", BASE if dest == self.fork else "upstream")
        for path, data in changes.items():
            if data is None:
                (self.work / path).unlink()
            else:
                self.put(path, data)
        oid = self.commit("apply fixture changes")
        cmd(self.work, "push", str(dest), "HEAD:master")
        return oid

    def run_sync(self, ci_result="success"):
        with tempfile.TemporaryDirectory(dir=self.root) as directory:
            candidate = prepare(self.git, self.origin, self.upstream, self.prs, Path(directory) / "candidate.bundle")
        return apply(self.git, self.origin, self.upstream, self.prs, candidate, ci_result=ci_result)

    def refs(self):
        return self.git.refs(self.origin)

    def pull(self, tip, *, base=BASE, body=MARKER + "\nfixture", merged_at=None,
             merge_commit_sha=None, repo=None, number=99):
        repo = repo or self.prs.repo
        return {"number": number, "merged_at": merged_at, "merge_commit_sha": merge_commit_sha,
                "html_url": "https://example.invalid/review", "title": "fixture", "body": body,
                "head": {"sha": tip, "ref": REVIEW, "repo": {"full_name": repo}},
                "base": {"ref": base, "repo": {"full_name": self.prs.repo}}}

    def merged_manual_review(self, *, squash=False):
        cmd(self.work, "switch", "-c", "manual-review", BASE)
        self.put("manual-repair", "reviewed repair\n")
        tip = self.commit("manual repair")
        cmd(self.work, "push", str(self.fork), f"HEAD:refs/heads/{REVIEW}")
        cmd(self.work, "switch", BASE)
        if squash:
            cmd(self.work, "merge", "--squash", "manual-review")
            base = self.commit("squashed manual repair")
        else:
            cmd(self.work, "merge", "--no-ff", "-m", "merge reviewed repair", "manual-review")
            base = cmd(self.work, "rev-parse", "HEAD").decode().strip()
        cmd(self.work, "push", str(self.fork), "HEAD:master")
        self.api.closed = self.pull(tip, merged_at="2026-12-06T00:00:00Z", merge_commit_sha=base)
        return base, tip

    def test_merged_inactive_manual_tip_is_retained_across_success_and_repeat(self):
        base, review = self.merged_manual_review()
        self.change(self.up, {"upstream-after-review": "new\n"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assertEqual((candidate.base, candidate.review), (base, review))
        self.assertEqual(apply(self.git, self.origin, self.upstream, self.prs, candidate,
                               ci_result="success"), "clean merge")
        self.assertEqual(self.refs(), (candidate.target, review))
        self.assertEqual(self.run_sync(), "included")
        self.assertEqual(self.refs(), (candidate.target, review))
        self.assertEqual(self.api.method, [])

    def test_merged_inactive_tip_can_be_replaced_by_failed_candidate_without_deletion(self):
        base, review = self.merged_manual_review()
        source = self.change(self.up, {"upstream-after-review": "new\n"})
        self.assertEqual(self.run_sync("failure"), "clean merge")
        default, parked = self.refs()
        self.assertEqual(default, base)
        self.assertNotEqual(parked, review)
        self.assertEqual(self.git.sha("show", "-s", "--format=%P", parked), f"{base} {source}")
        self.assertEqual(self.api.method, ["POST"])

    def test_active_manual_review_changes_refuse_without_writes(self):
        base = self.refs()[0]
        cmd(self.work, "switch", "-c", "active-manual", BASE)
        self.put("manual", "active edit\n")
        tip = self.commit("active manual edit")
        cmd(self.work, "push", str(self.fork), f"HEAD:refs/heads/{REVIEW}")
        self.api.row = self.pull(tip)
        self.change(self.up, {"upstream": "new\n"})
        with self.assertRaisesRegex(SyncError, "active review branch contains manual changes"):
            prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assertEqual(self.refs(), (base, tip))
        self.assertEqual(self.api.method, [])

    def test_active_pr_with_missing_review_branch_refuses_without_writes(self):
        base = self.refs()[0]
        self.api.row = self.pull("f" * 40)
        with self.assertRaisesRegex(SyncError, "review branch is missing"):
            prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assertEqual(self.refs(), (base, None))
        self.assertEqual(self.api.method, [])

    def test_inactive_unmerged_tip_refuses_without_writes(self):
        base, tip = self.merged_manual_review()
        self.api.closed["merged_at"] = None
        self.change(self.up, {"upstream": "new\n"})
        with self.assertRaisesRegex(SyncError, "not merged"):
            prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assertEqual(self.refs(), (base, tip))
        self.assertEqual(self.api.method, [])

    def test_squash_only_tip_refuses_without_writes(self):
        base, tip = self.merged_manual_review(squash=True)
        self.change(self.up, {"upstream": "new\n"})
        with self.assertRaisesRegex(SyncError, "neither a generated candidate nor merged"):
            prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assertEqual(self.refs(), (base, tip))
        self.assertEqual(self.api.method, [])

    def test_merged_tip_with_wrong_pr_ownership_refuses_without_writes(self):
        base, tip = self.merged_manual_review()
        self.api.closed["body"] = "maintainer pull request"
        self.change(self.up, {"upstream": "new\n"})
        with self.assertRaisesRegex(SyncError, "unmanaged"):
            prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assertEqual(self.refs(), (base, tip))
        self.assertEqual(self.api.method, [])

    def test_new_active_pr_using_review_as_base_invalidates_prepared_plan(self):
        self.change(self.up, {"upstream": "new\n"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.api.other.append({"number": 77, "body": "manual", "head": {
            "sha": "f" * 40, "ref": "manual", "repo": {"full_name": self.prs.repo}},
            "base": {"ref": REVIEW, "repo": {"full_name": self.prs.repo}}})
        with self.assertRaisesRegex(SyncError, "base of an active pull request"):
            apply(self.git, self.origin, self.upstream, self.prs, candidate, ci_result="success")
        self.assertEqual(self.refs(), (candidate.base, None))
        self.assertEqual(self.api.method, [])

    def assert_refused_without_writes(self, candidate, result="failure"):
        before = self.refs()
        with patch.object(self.git, "push", wraps=self.git.push) as push, self.assertRaises(SyncError):
            apply(self.git, self.origin, self.upstream, self.prs, candidate, ci_result=result)
        push.assert_not_called()
        self.assertEqual(self.refs(), before)
        self.assertEqual(self.api.method, [])

    def test_same_tip_pr_replacement_closure_and_appearance_across_ci(self):
        self.change(self.up, {"new": "park this"})
        self.run_sync("failure")
        self.api.method.clear()
        original = self.api.row
        active = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "active.bundle")
        self.api.row = original | {"number": 2}
        for result in ("success", "failure"):
            self.assert_refused_without_writes(active, result)
        self.api.closed, self.api.row = original, None
        self.assert_refused_without_writes(active, "success")
        inactive = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "inactive.bundle")
        self.api.row, self.api.closed = original, None
        self.assert_refused_without_writes(inactive, "success")

    def test_merged_evidence_identity_is_pinned_even_if_refs_are_unchanged(self):
        self.merged_manual_review()
        self.change(self.up, {"new": "candidate"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.api.closed["number"] += 1
        self.assert_refused_without_writes(candidate, "success")

    def test_active_use_during_report_refuses_before_push(self):
        _, tip = self.merged_manual_review()
        self.change(self.up, {"new": "candidate"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        for base in (REVIEW, BASE):
            def report(*args, target=base):
                row = self.pull(tip, base=target)
                if target == REVIEW:
                    row["head"]["ref"] = "repair"
                self.api.other = [row]
                return "fixture"

            with self.subTest(base=base), patch("sync_upstream.ci_failure_report", side_effect=report):
                self.assert_refused_without_writes(candidate)
            self.api.other.clear()

    def test_newer_unmanaged_closed_pr_refuses_before_parking(self):
        self.merged_manual_review()
        source = self.change(self.up, {"new": "candidate"})
        self.api.history = [self.pull(source, body="manual", number=100)]
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.assert_refused_without_writes(candidate)

    def test_closed_history_second_page_required_before_bundle_or_push(self):
        _, tip = self.merged_manual_review()
        self.change(self.up, {"new": "candidate"})
        before = self.refs()
        original = self.api.closed
        self.api.history = [original] + [self.pull(f"{n:040x}", number=n) for n in range(100, 199)]
        self.api.closed = None
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "control.bundle")
        self.api.closed = original | {"number": 200}
        bundle = self.root / "refused.bundle"
        with self.assertRaisesRegex(SyncError, "ambiguous"):
            prepare(self.git, self.origin, self.upstream, self.prs, bundle)
        self.assertFalse(bundle.exists())
        self.assertEqual(candidate.review, tip)
        self.assert_refused_without_writes(candidate, "success")
        self.api.closed = None

        def interrupted(endpoint, *args):
            if parse_qs(urlsplit(endpoint).query).get("page") == ["2"]:
                raise SyncError("page unavailable")
            return self.api.api(endpoint, *args)

        with patch.object(self.prs, "api", side_effect=interrupted):
            with self.assertRaisesRegex(SyncError, "page unavailable"):
                prepare(self.git, self.origin, self.upstream, self.prs, bundle)
            self.assert_refused_without_writes(candidate, "success")
        self.assertFalse(bundle.exists())
        self.assertEqual(before, self.refs())

    def test_publication_does_not_edit_a_replacement_after_push(self):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.api.method.clear()
        self.change(self.up, {"new": "second"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        push = self.git.push

        def replace_after_push(*args):
            push(*args)
            self.api.row = self.api.row | {"number": 2}

        with (patch.object(self.git, "push", side_effect=replace_after_push),
              self.assertRaisesRegex(SyncError, "before publication")):
            apply(self.git, self.origin, self.upstream, self.prs, candidate, ci_result="failure")
        self.assertEqual(self.refs()[0], candidate.base)
        self.assertNotEqual(self.refs()[1], candidate.review)
        self.assertEqual(self.api.method, [])

    def assert_upstream_drift_after_push(self, result, ref):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.api.method.clear()
        self.change(self.up, {"new": "second"})
        before = self.refs()
        push = self.git.push

        def advance(*args):
            push(*args)
            self.change(self.up, {"new": "third"})

        with (patch.object(self.git, "push", side_effect=advance) as pushed,
              self.assertRaisesRegex(SyncError, "Upstream branch moved")):
            self.run_sync(result)
        pushed.assert_called_once()
        _, branch, new, old = pushed.call_args.args
        self.assertEqual(branch, ref)
        self.assertEqual(old, before[0] if ref == BASE else before[1])
        self.assertEqual(self.refs(), (new, before[1]) if ref == BASE else (before[0], new))
        self.assertEqual(self.api.method, [])
        self.assertIsNotNone(self.api.row)

    def test_upstream_drift_holds_update_after_review_push(self):
        self.assert_upstream_drift_after_push("failure", REVIEW)

    def test_upstream_drift_holds_close_after_default_push(self):
        self.assert_upstream_drift_after_push("success", BASE)

    def assert_concurrent_fork_edit_survives(self, result, other):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.api.method.clear()
        before = self.refs()
        self.change(self.up, {"new": "second"})
        cmd(self.work, "fetch", str(self.fork), f"refs/heads/{other}")
        cmd(self.work, "switch", "-c", "maintainer", "FETCH_HEAD")
        self.put("manual", "keep")
        edited = self.commit("concurrent edit")
        refs = self.git.refs

        def during_read(remote):
            if remote is self.upstream:
                current = refs(self.origin)
                if current != before and edited not in current:
                    cmd(self.work, "push", str(self.fork), f"HEAD:refs/heads/{other}")
            return refs(remote)

        with (patch.object(self.git, "refs", side_effect=during_read),
              patch.object(self.git, "push", wraps=self.git.push) as pushes,
              self.assertRaisesRegex(SyncError, "Fork or review branch moved")):
            self.run_sync(result)
        pushes.assert_called_once()
        pushed = pushes.call_args.args[2]
        self.assertEqual(self.refs(), (edited, pushed) if other == BASE else (pushed, edited))
        self.assertEqual(self.api.method, [])
        self.assertIsNotNone(self.api.row)

    def test_concurrent_base_edit_during_upstream_check_holds_report(self):
        self.assert_concurrent_fork_edit_survives("failure", BASE)

    def test_concurrent_review_edit_during_upstream_check_holds_close(self):
        self.assert_concurrent_fork_edit_survives("success", REVIEW)

    def test_denied_reopen_preserves_old_tip_and_fresh_retry_pushes_once(self):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.prs.close(self.api.row)
        before = self.refs()
        self.change(self.up, {"new": "second"})
        self.api.method.clear()

        def deny(endpoint, payload=None, method="GET"):
            if method == "PATCH":
                self.assertEqual(endpoint, "/1")
                self.assertEqual(payload.get("state"), "open")
                raise SyncError("reopen denied")
            return self.api.api(endpoint, payload, method)

        with patch.object(self.git, "push", wraps=self.git.push) as pushed:
            with patch.object(self.prs, "api", side_effect=deny), self.assertRaisesRegex(SyncError, "denied"):
                self.run_sync("failure")
            pushed.assert_not_called()
            self.assertEqual(self.refs(), before)
            self.assertEqual(self.api.closed["head"]["sha"], before[1])
            self.run_sync("failure")
            self.run_sync("failure")
            pushed.assert_called_once_with(self.origin, REVIEW, self.refs()[1], before[1])
        self.assertEqual(self.api.row["number"], 1)
        self.assertEqual(self.api.method, ["PATCH", "PATCH"])
        self.assertNotEqual(self.refs()[1], before[1])
        self.assertEqual(self.refs()[0], before[0])

    def test_conflicting_same_number_reads_preserve_maintainer_edits(self):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.api.method.clear()
        self.change(self.up, {"new": "second"})
        old = self.api.row.copy()
        push = self.git.push

        def edit(*args):
            push(*args)
            self.api.row["body"] += "\nKeep this note"

        def read(endpoint, payload=None, method="GET"):
            rows = self.api.api(endpoint, payload, method)
            query = parse_qs(urlsplit(endpoint).query)
            if method == "GET" and rows and "head" in query and "base" not in query:
                return [rows[0] | {"body": old["body"]}]
            return rows

        with (patch.object(self.git, "push", side_effect=edit) as pushed,
              patch.object(self.prs, "api", side_effect=read),
              self.assertRaisesRegex(SyncError, "changed while planning")):
            self.run_sync("failure")
        pushed.assert_called_once()
        self.assertEqual(self.api.method, [])
        self.assertEqual(self.api.row["body"], old["body"] + "\nKeep this note")

    def test_read_failure_after_reopen_and_push_retries_only_report(self):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.prs.close(self.api.row)
        before = self.refs()
        self.api.method.clear()
        source = self.change(self.up, {"new": "second"})

        def interrupt(endpoint, payload=None, method="GET"):
            if method == "GET" and self.refs() != before:
                raise SyncError("read interrupted")
            if method == "PATCH":
                self.assertEqual(self.refs(), before)
                self.assertEqual(payload, {"state": "open"})
            return self.api.api(endpoint, payload, method)

        with (patch.object(self.prs, "api", side_effect=interrupt),
              self.assertRaisesRegex(SyncError, "read interrupted")):
            self.run_sync("failure")
        parked = self.refs()
        self.assertNotEqual(parked[1], before[1])
        self.assertEqual(self.api.method, ["PATCH"])
        self.assertEqual(self.api.row["number"], 1)
        self.assertNotIn(source, self.api.row["body"])
        with patch.object(self.git, "push", wraps=self.git.push) as pushed:
            self.run_sync("failure")
            pushed.assert_not_called()
        self.assertEqual(self.refs(), parked)
        self.assertEqual(self.api.method, ["PATCH", "PATCH"])
        self.assertEqual(self.api.row["number"], 1)
        self.assertIn(source, self.api.row["body"])

    def test_reopen_identity_drift_blocks_branch_change(self):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.prs.close(self.api.row)
        before = self.refs()
        self.api.method.clear()
        self.change(self.up, {"new": "second"})

        def replace(endpoint, payload=None, method="GET"):
            result = self.api.api(endpoint, payload, method)
            if method == "PATCH":
                self.api.row["number"] += 1
            return result

        with (patch.object(self.prs, "api", side_effect=replace),
              patch.object(self.git, "push", wraps=self.git.push) as pushed,
              self.assertRaisesRegex(SyncError, "reopen")):
            self.run_sync("failure")
        pushed.assert_not_called()
        self.assertEqual(before, self.refs())
        self.assertEqual(self.api.method, ["PATCH"])

    def test_unrelated_closed_tip_cannot_reopen(self):
        self.change(self.up, {"new": "first"})
        self.run_sync("failure")
        self.prs.close(self.api.row)
        self.api.method.clear()
        self.api.closed["head"]["sha"] = "b" * 40
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "retry.bundle")
        self.assert_refused_without_writes(candidate)

    def test_prepare_bundles_the_exact_candidate_without_publishing(self):
        base = self.change(self.fork, {"local": "keep"})
        source = self.change(self.up, {"remote": "up"})
        bundle = self.root / "sync-candidate.bundle"
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, bundle)
        self.assertEqual((candidate.mode, candidate.base, candidate.source, candidate.review),
                         ("clean merge", base, source, ""))
        self.assertEqual(self.refs(), (base, None))
        self.assertEqual(self.api.method, [])
        self.assertEqual(self.git.sha("rev-parse", "--is-bare-repository"), "true")
        self.assertEqual(cmd(self.root, "bundle", "list-heads", str(bundle)).decode().strip(),
                         f"{candidate.target} {CANDIDATE_REF}")
        checkout = self.root / "candidate"
        cmd(self.root, "clone", "--quiet", "--branch", CANDIDATE_REF.removeprefix("refs/heads/"), str(bundle), str(checkout))
        self.assertEqual(cmd(checkout, "rev-parse", "HEAD").decode().strip(), candidate.target)
        self.assertEqual((checkout / "local").read_text(), "keep")
        self.assertEqual((checkout / "remote").read_text(), "up")
        fresh = self.root / "apply"
        fresh.mkdir()
        self.assertEqual(apply(Git(fresh), self.origin, self.upstream, self.prs, candidate, ci_result="success"), "clean merge")
        self.assertEqual(self.refs(), (candidate.target, None))

    def test_cli_round_trip_and_read_only_upstream_probe(self):
        original = self.refs()
        source = self.change(self.up, {"remote": "up"})
        bundle = self.root / "sync-candidate.bundle"
        output = self.root / "github-output"
        env = dict(GITHUB_REPOSITORY=FORK, GITHUB_REF="refs/heads/master", GITHUB_OUTPUT=str(output),
                   GH_TOKEN="unused-fork-token", UPSTREAM_READ_TOKEN="unused-upstream-token")
        with (patch.dict(os.environ, env), patch("sync_upstream.Remote", side_effect=[self.origin, self.upstream]),
              patch("sync_upstream.GitHub", return_value=self.prs), patch("sync_upstream.verify_driver") as trust,
              patch.object(sys, "argv", [SCRIPT, "prepare", str(bundle)])):
            main()
            self.assertEqual(trust.call_args.args[1], original[0])
        expected = {"mode": "fast-forward", "base": original[0], "source": source,
                    "target": source, "review": "", "lifecycle": "none"}
        self.assertEqual(dict(line.split("=", 1) for line in output.read_text().splitlines()), expected)
        with (patch.dict(os.environ, env), patch("sync_upstream.Remote", side_effect=[self.origin, self.upstream]),
              patch("sync_upstream.verify_driver") as trust, patch("sync_upstream.GitHub") as prs,
              patch.object(sys, "argv", [SCRIPT, "verify-upstream"])):
            main()
            self.assertEqual(trust.call_args.args[1], original[0])
            prs.assert_not_called()
        self.assertEqual(self.refs(), original)
        self.assertEqual(self.api.method, [])
        expected_env = {"EXPECTED_" + key.upper(): value for key, value in expected.items()}
        apply_env = env | {"CANDIDATE_CI_RESULT": "success"} | expected_env
        with (patch.dict(os.environ, apply_env), patch("sync_upstream.Remote", side_effect=[self.origin, self.upstream]),
              patch("sync_upstream.GitHub", return_value=self.prs), patch("sync_upstream.verify_driver") as trust,
              patch.object(sys, "argv", [SCRIPT, "apply"])):
            main()
            self.assertEqual(trust.call_args.args[1], original[0])
        self.assertEqual(self.refs(), (source, None))
        self.assertEqual(self.api.method, [])

    def test_prepare_cli_failure_emits_no_plan_or_bundle(self):
        original = self.refs()
        source = self.change(self.up, {"remote": "up"})
        bundle = self.root / "sync-candidate.bundle"
        output = self.root / "github-output"
        env = dict(GITHUB_REPOSITORY=FORK, GITHUB_REF="refs/heads/master", GITHUB_OUTPUT=str(output),
                   GH_TOKEN="unused-fork-token", UPSTREAM_READ_TOKEN="unused-upstream-token")
        with (patch.dict(os.environ, env), patch("sync_upstream.Remote", side_effect=[self.origin, self.upstream]),
              patch("sync_upstream.GitHub", return_value=self.prs),
              patch("sync_upstream.verify_driver", side_effect=SyncError("Untrusted revision")),
              patch.object(sys, "argv", [SCRIPT, "prepare", str(bundle)]), self.assertRaisesRegex(SyncError, "Untrusted")):
            main()
        self.assertEqual(output.read_text(), "")
        self.assertFalse(bundle.exists())
        self.assertEqual(self.refs(), original)
        self.assertNotEqual(original[0], source)
        self.assertEqual(self.api.method, [])

    def test_apply_rejects_invalid_or_missing_explicit_plan_fields(self):
        values = {"EXPECTED_MODE": "fast-forward", "EXPECTED_BASE": "a" * 40, "EXPECTED_SOURCE": "b" * 40,
                  "EXPECTED_TARGET": "b" * 40, "EXPECTED_REVIEW": "", "EXPECTED_LIFECYCLE": "none"}
        for field, replacement in (("EXPECTED_MODE", "clean"), ("EXPECTED_TARGET", "HEAD"),
                                   ("EXPECTED_REVIEW", "fork/master"), ("EXPECTED_LIFECYCLE", ""),
                                   ("EXPECTED_LIFECYCLE", "b" * 63)):
            with (self.subTest(field=field), patch.dict(os.environ, values | {field: replacement}),
                  self.assertRaisesRegex(SyncError, "Invalid prepared sync plan")):
                expected_plan()
        for missing in ("EXPECTED_REVIEW", "EXPECTED_LIFECYCLE"):
            env = values.copy()
            del env[missing]
            with patch.dict(os.environ, env, clear=True), self.assertRaisesRegex(SyncError, missing):
                expected_plan()

    def test_apply_rejects_drift_in_every_field_before_any_mutation(self):
        base = self.change(self.fork, {"shared": "ours"})
        self.change(self.up, {"shared": "theirs"})
        bundle = self.root / "sync-candidate.bundle"
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, bundle)
        self.assertEqual(candidate.mode, "review")
        self.assertFalse(bundle.exists())
        for field in candidate._fields:
            with self.subTest(field=field):
                wrong = candidate._replace(**{field: "included" if field == "mode" else "e" * 40})
                with self.assertRaisesRegex(SyncError, rf"changed since prepare \({field}\)"):
                    apply(self.git, self.origin, self.upstream, self.prs, wrong)
                self.assertEqual(self.refs(), (base, None))
                self.assertEqual(self.api.method, [])

    def test_apply_re_fetches_upstream_before_publishing(self):
        self.change(self.up, {"remote": "up"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")

        def upstream_advances():
            self.change(self.up, {"remote": "advanced"})

        with (patch.object(self.prs, "current", side_effect=upstream_advances),
              self.assertRaisesRegex(SyncError, "Upstream branch moved while planning")):
            apply(self.git, self.origin, self.upstream, self.prs, candidate)
        self.assertEqual(self.refs(), (candidate.base, None))
        self.assertEqual(self.api.method, [])

    def test_apply_refuses_upstream_drift_since_prepare(self):
        self.change(self.up, {"remote": "up"})
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        self.change(self.up, {"remote": "advanced"})
        with self.assertRaisesRegex(SyncError, r"changed since prepare \(source, target\)"):
            apply(self.git, self.origin, self.upstream, self.prs, candidate)
        self.assertEqual(self.refs(), (candidate.base, None))
        self.assertEqual(self.api.method, [])

    def check_queued_automation_drift(self, path):
        event = self.change(self.fork, {
            SCRIPT: "trusted script",
            WORKFLOW: "trusted sync workflow",
            VALIDATION_WORKFLOW: "trusted validation workflow",
        })
        base = self.change(self.fork, {"local": "unrelated"})
        self.change(self.up, {"remote": "up"})
        with patch.dict(os.environ, GITHUB_SHA=event):
            candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle", verify_driver)
            self.assertEqual(candidate.base, base)
            changed = self.change(self.fork, {path: "replacement"})
            with self.assertRaisesRegex(SyncError, "Sync automation changed"):
                prepare(self.git, self.origin, self.upstream, self.prs, self.root / "bad.bundle", verify_driver)
            with self.assertRaisesRegex(SyncError, "Sync automation changed"):
                apply(self.git, self.origin, self.upstream, self.prs, candidate, verify_driver)
        self.assertEqual(self.refs(), (changed, None))
        self.assertFalse((self.root / "bad.bundle").exists())
        self.assertEqual(self.api.method, [])

    def test_queued_driver_must_match_in_both_phases(self):
        self.check_queued_automation_drift(SCRIPT)

    def test_queued_sync_workflow_must_match_in_both_phases(self):
        self.check_queued_automation_drift(WORKFLOW)

    def test_queued_validation_workflow_must_match_in_both_phases(self):
        self.check_queued_automation_drift(VALIDATION_WORKFLOW)

    def test_noop_and_fast_forward(self):
        self.assertEqual(self.run_sync(), "included")
        tip = self.change(self.up, {"public": "up"})
        self.assertEqual(self.run_sync(), "fast-forward")
        self.assertEqual(self.refs(), (tip, None))
        self.assertEqual(self.run_sync(), "included")
        self.assertEqual(self.api.method, [])

    @patch("sync_upstream.conflict_report", side_effect=AssertionError("clean sync requested conflict context"))
    def test_clean_divergence_preserves_factory(self, report):
        base = self.change(self.fork, {"crates/core/src/factory/admission.rs": "fork"})
        src = self.change(self.up, {"upstream-only": "new"})
        self.assertEqual(self.run_sync(), "clean merge")
        tip, review = self.refs()
        self.assertIsNone(review)
        self.assertEqual(self.git.sha("show", "-s", "--format=%P", tip), f"{base} {src}")
        self.assertEqual(cmd(self.fork, "show", tip + ":crates/core/src/factory/admission.rs"), b"fork")
        self.assertEqual(self.run_sync(), "included")

    @patch.dict(os.environ, {"GITHUB_RUN_ID": "1234567890"})
    def test_clean_merge_ci_failure_parks_the_candidate_on_review(self):
        base = self.change(self.fork, {"local": "keep"})
        source = self.change(self.up, {"remote": "up"})
        parked = set()
        for _ in range(2):
            self.assertEqual(self.run_sync("failure"), "clean merge")
            parked.add(self.refs())
        self.assertEqual(len(parked), 1)
        tip = parked.pop()[1]
        self.assertEqual(self.refs(), (base, tip))
        self.assertEqual(self.api.method, ["POST"])
        row = self.api.row
        self.assertEqual(row["title"], FAILURE_TITLE)
        self.assertTrue(row["body"].startswith(MARKER))
        for text in ("CI checks failed", "left `master` untouched", base, source, tip,
                     "compare/" + base + "..." + tip, "actions/runs/1234567890",
                     "merge commit to retain upstream ancestry"):
            self.assertIn(text, row["body"])
        self.assertEqual(self.run_sync("success"), "clean merge")
        self.assertEqual(self.refs(), (tip, tip))
        self.assertEqual(self.api.method, ["POST", "PATCH"])
        self.assertIsNone(self.api.row)

    def test_fast_forward_ci_failure_parks_a_deterministic_merge_commit(self):
        base = self.refs()[0]
        source = self.change(self.up, {"public": "up"})
        parked = set()
        for _ in range(2):
            self.assertEqual(self.run_sync("failure"), "fast-forward")
            parked.add(self.refs()[1])
        self.assertEqual(len(parked), 1)
        tip = parked.pop()
        self.assertEqual(self.refs(), (base, tip))
        self.assertEqual(self.git.sha("show", "-s", "--format=%P", tip), f"{base} {source}")
        self.assertEqual(self.git.sha("rev-parse", tip + "^{tree}"), self.git.sha("rev-parse", source + "^{tree}"))
        self.assertEqual(self.api.row["title"], FAILURE_TITLE)
        self.assertEqual(self.api.method, ["POST"])
        self.assertEqual(self.run_sync("success"), "fast-forward")
        self.assertEqual(self.refs(), (source, tip))
        self.assertEqual(self.api.method, ["POST", "PATCH"])
        self.assertIsNone(self.api.row)

    def test_direct_modes_refuse_publication_without_a_finished_candidate_ci(self):
        base = self.change(self.fork, {"local": "keep"})
        source = self.change(self.up, {"remote": "up"})
        os.environ.pop("CANDIDATE_CI_RESULT", None)
        candidate = prepare(self.git, self.origin, self.upstream, self.prs, self.root / "candidate.bundle")
        with self.assertRaisesRegex(SyncError, "did not finish"):
            apply(self.git, self.origin, self.upstream, self.prs, candidate)
        with self.assertRaisesRegex(SyncError, "did not finish"):
            apply(self.git, self.origin, self.upstream, self.prs, candidate, ci_result="skipped")
        with (patch.dict(os.environ, {"CANDIDATE_CI_RESULT": "cancelled"}),
              self.assertRaisesRegex(SyncError, "Candidate CI result must be")):
            apply(self.git, self.origin, self.upstream, self.prs, candidate)
        self.assertEqual(self.refs(), (base, None))
        self.assertEqual(self.api.method, [])

    def test_conflict_binary_unusual_path_and_independent_hunk(self):
        weird = 'tab\t"newline\n`code`'
        base = self.change(self.fork, {"lines": "ours\n" + "gap\n" * 10 + "keep ours\n",
                                     "binary": b"our\x00", weird: "ours", "fork-only": "keep"})
        src = self.change(self.up, {"lines": "theirs\n" + "gap\n" * 10 + "base\n",
                                   "binary": b"their\x00", weird: "theirs"})
        self.assertEqual(self.run_sync(), "review")
        self.assertEqual(base, self.refs()[0])
        tip = self.refs()[1]
        self.assertEqual(cmd(self.fork, "show", tip + ":lines"), b"theirs\n" + b"gap\n" * 10 + b"keep ours\n")
        self.assertEqual(cmd(self.fork, "show", tip + ":binary"), b"their\x00")
        self.assertEqual(cmd(self.fork, "show", tip + ":fork-only"), b"keep")
        body = self.api.row["body"]
        for substring in ['Touched changed fork lines within "lines" lines 1–1', "Overlapping lines in the original merge", "Fork side\n    ours", "Upstream side\n    theirs", "-ours", "+theirs", "+keep ours", "combined entry", "Factory impact needs review", tip, src, base, '"binary"', '"lines"', '\\t', '\\n']:
            self.assertIn(substring, body)
        self.assertEqual(self.run_sync(), "review")
        self.assertEqual(tip, self.refs()[1])
        self.assertEqual(self.api.method, ["POST"])
        self.change(self.up, {"new upstream file": "second source"})
        self.assertEqual(self.run_sync(), "review")
        self.assertNotEqual(tip, self.refs()[1])
        self.assertEqual(self.api.method, ["POST", "PATCH"])
        cmd(self.work, "fetch", str(self.fork), f"refs/heads/{REVIEW}")
        cmd(self.work, "push", str(self.fork), "FETCH_HEAD:refs/heads/master")
        self.assertEqual(self.run_sync(), "included")
        self.assertIsNone(self.api.row)

    def check_renamed_edits(self, fork_head):
        gap = "gap\n" * 10
        base = self.change(self.fork, {"lines": None, "z-fork": fork_head + gap + "fork tail\n"})
        source = self.change(self.up, {"lines": None, "a-upstream": "upstream head\n" + gap + "base\n"})
        self.assertEqual(self.run_sync(), "review")
        default, tip = self.refs()
        self.assertEqual(default, base)
        self.assertEqual(cmd(self.fork, "show", tip + ":a-upstream"),
                         ("upstream head\n" + gap + "fork tail\n").encode())
        self.assertEqual(cmd(self.fork, "ls-tree", tip, "lines", "z-fork"), b"")
        self.assertEqual(self.git.sha("show", "-s", "--format=%P", tip), f"{base} {source}")
        for path in ('"a-upstream"', '"lines"', '"z-fork"'):
            self.assertIn(path, self.api.row["body"])
        self.assertIn("fork tail", self.api.row["body"])
        self.assertIn('"z-fork" — removed', self.api.row["body"])

    def test_divergent_renames_keep_disjoint_edits(self):
        self.check_renamed_edits("base\n")

    def test_divergent_renames_favor_upstream_only_for_overlapping_edits(self):
        self.check_renamed_edits("fork head\n")

    def test_divergent_renames_with_occupied_destination_stop_before_push(self):
        original = (self.work / "lines").read_bytes()
        base = self.change(self.fork, {"lines": None, "z-fork": original})
        self.change(self.up, {"lines": None, "a-upstream": original,
                              "z-fork": "independent upstream addition\n"})
        with self.assertRaisesRegex(SyncError, "Ambiguous rename"):
            self.run_sync()
        self.assertEqual(self.refs(), (base, None))
        self.assertEqual(self.api.method, [])

    def test_rename_rename_and_modify_delete(self):
        original = (self.work / "old").read_bytes()
        self.change(self.fork, {"old": None, "fork-name": original, "shared": "fork edits",
                               "unrelated": "retain"})
        self.change(self.up, {"old": None, "up-name": original, "shared": None})
        self.assertEqual(self.run_sync(), "review")
        tip = self.refs()[1]
        self.assertEqual(cmd(self.fork, "show", tip + ":up-name"), original)
        self.assertEqual(cmd(self.fork, "ls-tree", tip, "old", "fork-name", "shared"), b"")
        self.assertIn('"fork-name"', self.api.row["body"])
        self.assertIn('"up-name"', self.api.row["body"])
        self.assertEqual(cmd(self.fork, "show", tip + ":unrelated"), b"retain")

    def test_rename_delete_in_both_directions(self):
        original = (self.work / "old").read_bytes()
        self.change(self.fork, {"shared": None, "from-fork": "initial\n", "old": None})
        self.change(self.up, {"shared": None, "old": None, "from-upstream": original})
        self.assertEqual(self.run_sync(), "review")
        tip = self.refs()[1]
        self.assertEqual(cmd(self.fork, "ls-tree", tip, "from-fork", "old", "shared"), b"")
        self.assertEqual(cmd(self.fork, "show", tip + ":from-upstream"), original)

    def test_directory_file_in_both_directions(self):
        self.change(self.fork, {"A": "ours", "B/file": "ours", "keep": "ours"})
        self.change(self.up, {"A/file": "theirs", "B": "theirs"})
        self.assertEqual(self.run_sync(), "review")
        tip = self.refs()[1]
        for path, expected in [("A/file", b"theirs"), ("B", b"theirs"), ("keep", b"ours")]:
            self.assertEqual(cmd(self.fork, "show", tip + ":" + path), expected)
        self.assertEqual(cmd(self.fork, "ls-tree", tip, "B/file"), b"")
        self.assertIn('"B/file"', self.api.row["body"])

    def test_report_linear_context_and_visibility(self):
        self.change(self.fork, {"shared": "fork"})
        cmd(self.work, "commit", "--amend", "-qm", "OMA-24 retain ledger")
        cmd(self.work, "push", "--force", str(self.fork), "HEAD:master")
        self.change(self.up, {"shared": "upstream"})
        issue = dict(identifier="OMA-24", title="Factory ledger", url="https://linear.app/test/issue/OMA-24",
                     project={"id": FACTORY_PROJECT}, description="## Acceptance criteria\n- Keep ledger\n## Notes\nprivate note")
        def metadata(suffix=""):
            if suffix:
                return [{"number": 42, "title": "OMA-25 scope", "body": ""}]
            return visibility
        self.prs.metadata = metadata
        for visibility in ({"visibility": "private"}, {"visibility": "public"}, None):
            with (patch.dict(os.environ, LINEAR_READ_TOKEN="fake"),
                  patch("sync_upstream.read_json", return_value={"data": {"issue": issue}}) as lookup):
                self.assertEqual(self.run_sync(), "review")
                body = self.api.row["body"]
                self.assertIn("commit mentions OMA-24", body)
                self.assertIn("#42", body)
                self.assertIn("mentions OMA-25", body)
                self.assertIn("Factory impact needs review", body)
                self.assertNotIn("private note", body)
                if visibility == {"visibility": "private"}:
                    self.assertIn("Keep ledger", body)
                    self.assertEqual(lookup.call_count, 2)
                else:
                    lookup.assert_not_called()
                    self.assertNotIn("Keep ledger", body)
        visibility = {"visibility": "private"}
        with patch.dict(os.environ, LINEAR_READ_TOKEN="fake"), patch("sync_upstream.read_json", return_value=None):
            self.assertEqual(self.run_sync(), "review")
            self.assertIn("Factory impact needs review", self.api.row["body"])
            self.assertNotIn("Keep ledger", self.api.row["body"])

    def test_report_budget_keeps_all_paths(self):
        changes = {f"file-{n}": "ours\n" for n in range(8)}
        self.change(self.fork, changes)
        self.change(self.up, dict.fromkeys(changes, "theirs\n"))
        with patch("sync_upstream.BODY_LIMIT", 2500):
            self.assertEqual(self.run_sync(), "review")
        body = self.api.row["body"]
        self.assertLessEqual(len(body.encode()), 2500)
        self.assertIn("omitted for size", body)
        for name in changes:
            self.assertIn(f'"{name}"', body)

    def test_reuses_closed_unmerged_review(self):
        self.change(self.fork, {"shared": "ours"})
        self.change(self.up, {"shared": "theirs"})
        self.run_sync()
        self.prs.close(self.api.row)
        self.run_sync()
        self.assertEqual(self.api.method, ["POST", "PATCH", "PATCH"])
        self.assertEqual(self.api.row["number"], 1)

    def test_concurrent_default_update_at_push(self):
        self.change(self.fork, {"local": "ours"})
        self.change(self.up, {"remote": "theirs"})
        push = self.git.push
        def other_writer(remote, ref, new, old):
            self.winner = self.change(self.fork, {"third": "concurrent"})
            return push(remote, ref, new, old)
        self.git.push = other_writer
        with self.assertRaises(SyncError):
            self.run_sync()
        self.assertEqual(self.refs(), (self.winner, None))
        self.assertEqual(self.api.method, [])

    def test_default_rewind_even_when_push_would_fast_forward(self):
        initial = self.refs()[0]
        self.change(self.fork, {"local": "ours"})
        self.change(self.up, {"remote": "theirs"})
        push = self.git.push
        def rewind(remote, ref, new, old):
            cmd(self.fork, "update-ref", "refs/heads/master", initial, old)
            return push(remote, ref, new, old)
        self.git.push = rewind
        with self.assertRaises(SyncError):
            self.run_sync()
        self.assertEqual(self.refs(), (initial, None))

    def test_review_race_and_manual_commit(self):
        base = self.change(self.fork, {"shared": "local"})
        self.change(self.up, {"shared": "remote"})
        push = self.git.push
        def review_race(remote, ref, new, old):
            cmd(self.fork, "update-ref", f"refs/heads/{REVIEW}", base)
            return push(remote, ref, new, old)
        self.git.push = review_race
        with self.assertRaises(SyncError):
            self.run_sync()
        self.assertEqual(self.refs(), (base, base))
        self.git.push = push
        with self.assertRaisesRegex(SyncError, "unmanaged"):
            self.run_sync()
        self.assertEqual(self.api.method, [])

    def test_rejected_default_push(self):
        base = self.refs()[0]
        self.change(self.up, {"shared": "new"})
        hook = self.fork / "hooks" / "pre-receive"
        hook.parent.mkdir()
        hook.write_text("#!/bin/sh\nexit 1\n")
        hook.chmod(0o700)
        with self.assertRaises(SyncError):
            self.run_sync()
        self.assertEqual(self.refs(), (base, None))
        self.assertEqual(self.api.method, [])

    def test_default_moves_during_review_publication(self):
        base = self.change(self.fork, {"shared": "ours"})
        self.change(self.up, {"shared": "theirs"})
        publish = self.prs.publish
        def concurrent_update(*args):
            publish(*args)
            self.winner = self.change(self.fork, {"factory": "keep it"})
        self.prs.publish = concurrent_update
        with self.assertRaisesRegex(SyncError, "during PR publication"):
            self.run_sync()
        self.assertIn(base, self.api.row["body"])
        self.assertEqual(self.refs()[0], self.winner)
        self.prs.publish = publish
        self.assertEqual(self.run_sync(), "review")
        self.assertIn(self.winner, self.api.row["body"])
        self.assertEqual(cmd(self.fork, "show", self.refs()[1] + ":factory"), b"keep it")
        self.assertEqual(self.api.method, ["POST", "PATCH"])

    def test_symlink_conflict_uses_upstream_file_without_following_link(self):
        (self.work / "link").symlink_to(self.root / "outside")
        base = self.change(self.fork, {"fork-only": "ours"})
        self.change(self.up, {"link": "upstream file"})
        self.assertEqual(self.run_sync(), "review")
        self.assertEqual(self.refs()[0], base)
        tip = self.refs()[1]
        self.assertEqual(cmd(self.fork, "show", tip + ":link"), b"upstream file")
        self.assertEqual(cmd(self.fork, "ls-tree", tip, "link").split()[0], b"100644")
        self.assertFalse((self.root / "outside").exists())

    def test_pr_denial_then_retry(self):
        base = self.change(self.fork, {"shared": "ours"})
        self.change(self.up, {"shared": "theirs"})
        publish = self.prs.publish
        def deny(*args):
            raise SyncError("PR creation denied")
        self.prs.publish = deny
        with self.assertRaisesRegex(SyncError, "denied"):
            self.run_sync()
        old_refs = self.refs()
        self.assertEqual(base, old_refs[0])
        self.prs.publish = publish
        self.assertEqual(self.run_sync(), "review")
        self.assertEqual(self.refs(), old_refs)
        self.assertEqual(self.api.method, ["POST"])
        self.api.row["body"] = "maintainer PR"
        with self.assertRaisesRegex(SyncError, "unmanaged"):
            self.run_sync()


if __name__ == "__main__":
    unittest.main()
