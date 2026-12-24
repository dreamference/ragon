"""Exercise release queue policy using synthetic GitHub events and a disposable Git history."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import yaml

from scripts import release_queue

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/release_queue.py"
PROOF_BRANCH = "r12/queue-proof-244"
PULL_HEAD = "a" * 40
MERGE_HEAD = "b" * 40
BASE_HEAD = "c" * 40
TRACKER_REF = "dreamference/ragon-tracker#244"


class ReleaseQueueTests(unittest.TestCase):
    def test_pull_request_requires_a_tracker_reference(self):
        for title, body, expected in (
            (f"Change ({TRACKER_REF})", None, 0),
            ("Change", "https://github.com/dreamference/ragon-tracker/issues/244", 0),
            ("Change #244", None, 1),
            ("Change", "dreamference/ragon#244", 1),
            ("Change", "<!-- Tracker: dreamference/ragon-tracker#244 -->", 1),
            ("Change", "https://github.com/dreamference/ragon-tracker/issues/244x", 1),
            ("Change", f"Fixes other-{TRACKER_REF}", 1),
            ("Change", f"Fixes other.{TRACKER_REF}", 1),
            ("Escape `<!--` in Markdown", f"Fixes {TRACKER_REF}", 0),
            ("Unclosed title <!--", f"Fixes {TRACKER_REF}\n-->", 0),
            ("Change", f"Escape `` `<!--` ``\nFixes {TRACKER_REF}\n-->", 0),
            ("Change", f"<!--\nFixes {TRACKER_REF}\n-->", 1),
            ("Change", f"````html\n<!--\n```\n````\nFixes {TRACKER_REF}\n-->", 0),
            ("Change", f"Unclosed body <!--\nFixes {TRACKER_REF}", 0),
        ):
            with self.subTest(title=title, body=body), tempfile.TemporaryDirectory() as tmp:
                event_path = Path(tmp) / "event.json"
                event_path.write_text(json.dumps({"pull_request": {"title": title, "body": body}}))
                result = subprocess.run(
                    [sys.executable, str(SCRIPT), "check"],
                    env={
                        **os.environ,
                        "GITHUB_EVENT_NAME": "pull_request",
                        "GITHUB_EVENT_PATH": str(event_path),
                    },
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, expected, result.stdout + result.stderr)

    def test_merge_group_rechecks_the_current_pull_request(self):
        event = {
            "merge_group": {
                "base_ref": f"refs/heads/{PROOF_BRANCH}",
                "head_ref": f"refs/heads/gh-readonly-queue/{PROOF_BRANCH}/pr-7-{BASE_HEAD}",
                "head_sha": MERGE_HEAD,
            },
        }
        pull = {
            "state": "open",
            "base": {"ref": PROOF_BRANCH},
            "head": {"sha": PULL_HEAD},
            "title": "Synthetic change",
            "body": TRACKER_REF,
        }
        merge = {"parents": [{"sha": BASE_HEAD}, {"sha": PULL_HEAD}]}
        with patch.object(release_queue, "github_get", return_value=None) as api:
            api.side_effect = lambda path: {"pulls/7": pull, f"git/commits/{MERGE_HEAD}": merge}[
                path
            ]
            release_queue.check_event("merge_group", event)
            pull["body"] = None
            with self.assertRaisesRegex(release_queue.QueueCheckError, "Name an issue"):
                release_queue.check_event("merge_group", event)
            pull["body"] = TRACKER_REF
            pull["head"]["sha"] = "d" * 40
            with self.assertRaisesRegex(release_queue.QueueCheckError, "does not match"):
                release_queue.check_event("merge_group", event)

            second_head = "e" * 40
            second_pull = {**pull, "head": {"sha": "d" * 40}}
            api.side_effect = {
                "pulls/8": second_pull,
                f"git/commits/{second_head}": {
                    "parents": [{"sha": MERGE_HEAD}, {"sha": second_pull["head"]["sha"]}]
                },
            }.__getitem__
            event["merge_group"]["head_ref"] = (
                f"refs/heads/gh-readonly-queue/{PROOF_BRANCH}/pr-8-{BASE_HEAD}"
            )
            event["merge_group"]["head_sha"] = second_head
            release_queue.check_event("merge_group", event)
            second_pull["body"] = None
            with self.assertRaisesRegex(release_queue.QueueCheckError, "Name an issue"):
                release_queue.check_event("merge_group", event)

            event["merge_group"]["head_ref"] = f"refs/heads/other/pr-7-{BASE_HEAD}"
            with self.assertRaisesRegex(release_queue.QueueCheckError, "Unrecognized"):
                release_queue.check_event("merge_group", event)

    def test_proof_rules_require_the_scoped_workflow_and_queue(self):
        ruleset = json.loads((ROOT / ".github/rulesets/release-queue-proof.json").read_text())
        workflow = yaml.safe_load((ROOT / ".github/workflows/release-queue.yml").read_text())
        triggers = workflow["on"]
        self.assertEqual(ruleset["enforcement"], "disabled")
        self.assertEqual(ruleset["bypass_actors"], [])
        self.assertEqual(
            ruleset["conditions"]["ref_name"],
            {"include": [f"refs/heads/{PROOF_BRANCH}"], "exclude": []},
        )
        self.assertEqual(set(triggers), {"pull_request", "merge_group"})
        for trigger in triggers.values():
            self.assertEqual(trigger["branches"], [PROOF_BRANCH])
        self.assertIn("edited", triggers["pull_request"]["types"])
        self.assertEqual(triggers["merge_group"]["types"], ["checks_requested"])
        self.assertEqual(workflow["permissions"], {"contents": "read", "pull-requests": "read"})
        rules = {rule["type"]: rule.get("parameters") for rule in ruleset["rules"]}
        self.assertEqual(
            set(rules),
            {
                "deletion",
                "non_fast_forward",
                "pull_request",
                "required_status_checks",
                "merge_queue",
            },
        )
        check = workflow["jobs"]["issue-reference"]
        self.assertEqual(
            check["steps"][0]["with"],
            {
                "ref": "${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha }}",
                "persist-credentials": False,
            },
        )
        self.assertTrue(
            any(
                step.get("run") == "python3 scripts/release_queue.py check"
                for step in check["steps"]
            )
        )
        self.assertEqual(
            rules["required_status_checks"]["required_status_checks"],
            [{"context": check["name"], "integration_id": 15368}],
        )
        self.assertEqual(rules["pull_request"]["allowed_merge_methods"], ["merge"])
        self.assertEqual(rules["merge_queue"]["merge_method"], "MERGE")
        self.assertEqual(rules["merge_queue"]["grouping_strategy"], "ALLGREEN")
        self.assertGreaterEqual(rules["merge_queue"]["max_entries_to_build"], 2)
        self.assertEqual(rules["merge_queue"]["min_entries_to_merge"], 1)
        self.assertEqual(rules["merge_queue"]["max_entries_to_merge"], 1)


BOT_NAME = "fixture-ci[bot]"
BOT_EMAIL = "123+fixture-ci[bot]@users.noreply.github.com"
BOT = f"{BOT_NAME} <{BOT_EMAIL}>"


class ReleaseQueueAuditTests(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(tempfile.TemporaryDirectory())
        self.repo = Path(tmp)
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": tmp,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "GitHub",
            "GIT_AUTHOR_EMAIL": "noreply@github.com",
            "GIT_COMMITTER_NAME": "GitHub",
            "GIT_COMMITTER_EMAIL": "noreply@github.com",
        }
        self.git("init", "--quiet")
        self.git("commit", "--quiet", "--allow-empty", "-m", "Base")
        self.base = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", f"{self.base}^{{tree}}")

    def git(self, *args, **identity):
        return subprocess.run(
            ["git", *args],
            env=self.env | identity,
            cwd=self.repo,
            text=True,
            capture_output=True,
            check=True,
        ).stdout.strip()

    def audit(self, head, *options):
        return subprocess.run(
            [sys.executable, str(SCRIPT), "audit", self.base, head, *options],
            cwd=self.repo,
            env=self.env,
            text=True,
            capture_output=True,
            check=False,
        )

    def check_known_bugs(self, base, target, incoming, result):
        return subprocess.run(
            [sys.executable, str(SCRIPT), "check-known-bugs", base, target, incoming, result],
            cwd=self.repo,
            env=self.env,
            text=True,
            capture_output=True,
            check=False,
        )

    def commit_register(self, text, message):
        (self.repo / "tests/known_bugs.txt").write_text(text, encoding="utf-8")
        self.git("add", "tests")
        self.git("commit", "--allow-empty", "-m", message)
        return self.git("rev-parse", "HEAD")

    def branch_with(self, name, start, *picks):
        self.git("switch", "-c", name, start)
        self.git("commit", "--allow-empty", "-m", f"Work on {name}")
        for pick in picks:
            self.git("cherry-pick", "--allow-empty", "--keep-redundant-commits", pick)

    def test_known_bug_check_refuses_an_entry_restored_by_union(self):
        register = self.repo / "tests/known_bugs.txt"
        register.parent.mkdir()
        (self.repo / ".gitattributes").write_bytes((ROOT / ".gitattributes").read_bytes())
        old = "7 tests/sample.py::test_old\n"
        new = "7 tests/sample.py::test_new\n"
        added = "8 tests/sample.py::test_other\n"
        register.write_text(old, encoding="utf-8")
        self.git("add", ".gitattributes", "tests")
        self.git("commit", "-m", "Register the marked test")
        base = self.git("rev-parse", "HEAD")

        self.git("switch", "-c", "append", base)
        register.write_text(old + added, encoding="utf-8")
        self.git("commit", "-am", "Register another marked test")
        append = self.git("rev-parse", "HEAD")

        for branch, replacement in (("rename", new), ("remove", "")):
            self.git("switch", "-c", branch, base)
            register.write_text(replacement, encoding="utf-8")
            self.git("commit", "-am", "Update the marked test")
            changed = self.git("rev-parse", "HEAD")

            cases = (
                ("cherry-pick", append, changed),
                ("cherry-pick", changed, append),
                ("merge", append, changed),
                ("merge", changed, append),
            )
            for operation, target, incoming in cases:
                with self.subTest(operation=operation, branch=branch, target=target):
                    self.git("switch", "--detach", target)
                    # Union can turn a pure removal into an empty pick: keep it as the result.
                    keep = ["--keep-redundant-commits"] if operation == "cherry-pick" else []
                    self.git(operation, *keep, incoming)
                    self.assertIn(old, register.read_text(encoding="utf-8"))
                    bad = self.check_known_bugs(base, target, incoming, "HEAD")
                    self.assertEqual(bad.returncode, 1, bad.stderr)
                    self.assertIn("restored a removed known-bug entry", bad.stderr)

                    register.write_text(replacement + added, encoding="utf-8")
                    self.git("add", "tests")
                    clean = self.check_known_bugs(base, target, incoming, self.git("write-tree"))
                    self.assertEqual(clean.returncode, 0, clean.stderr)
                    self.git("restore", "--source=HEAD", "--staged", "--worktree", "tests")

    def test_known_bug_check_accepts_a_mark_renewed_after_the_fix(self):
        register = self.repo / "tests/known_bugs.txt"
        register.parent.mkdir()
        row = "7 tests/sample.py::test_old\n"
        keep = "8 tests/sample.py::test_keep\n"

        def commit(text, message):
            register.write_text(text, encoding="utf-8")
            self.git("add", "tests")
            self.git("commit", "-m", message)
            return self.git("rev-parse", "HEAD")

        base = commit(row + keep, "Register the marked tests")
        self.git("switch", "-c", "released", base)
        released = commit(keep, "Fix the bug and drop its row")
        self.git("switch", "-c", "stale", base)
        stale = commit(row + keep + "9 tests/sample.py::test_more\n", "Register another test")
        self.git("switch", "-c", "renewed", base)
        self.git("commit", "--allow-empty", "-m", "Work before the fix")
        self.git("cherry-pick", released)
        fixed = self.git("rev-parse", "HEAD")
        renewed = commit(row + keep, "Mark the test again for a regression")

        self.git("switch", "-c", "replayed", renewed)
        self.git("rebase", "--onto", released, base)
        self.assertIn(row, register.read_text(encoding="utf-8"))
        cases = (
            ("renewed by the incoming side", released, renewed, 0),
            ("renewed by the target", renewed, released, 0),
            ("fixed on both sides", released, fixed, 1),
            ("never renewed", released, stale, 1),
        )
        for name, target, incoming, code in cases:
            with self.subTest(name):
                got = self.check_known_bugs(base, target, incoming, "HEAD")
                self.assertEqual(got.returncode, code, got.stderr)
                self.assertEqual("restored a removed" in got.stderr, bool(code), got.stderr)

        # The newest edit counts: a renewed row that was fixed again is stale when a merge revives it.
        self.git("switch", "-c", "fixed-again", renewed)
        commit(keep, "Fix the regression")
        self.git("merge", "--no-ff", "--no-commit", "-s", "ours", stale)
        revived = commit(row + keep, "Merge a branch and revive the row")
        got = self.check_known_bugs(base, released, revived, "HEAD")
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertIn("restored a removed known-bug entry", got.stderr)

    def test_known_bug_check_refuses_a_renewal_older_than_the_last_fix(self):
        """Each renewal has to know every fix of the other side (#1477)."""
        register = self.repo / "tests/known_bugs.txt"
        register.parent.mkdir()
        row = "7 tests/sample.py::test_old\n"
        keep = "8 tests/sample.py::test_keep\n"
        more = "9 tests/sample.py::test_more\n"

        commit, branch = self.commit_register, self.branch_with
        base = commit(row + keep, "Register the marked tests")
        branch("released", base)
        first = commit(keep, "Drop the row")
        again = commit(row + keep, "Mark the test again")
        released = commit(keep, "Drop the row")

        branch("obsolete", base, first, again)
        obsolete = commit(row + keep + more, "Register another test")
        self.git("switch", "-c", "replayed", obsolete)
        self.git("rebase", "--onto", released, base)
        self.assertIn(row, register.read_text(encoding="utf-8"))

        branch("own-fix", base)
        commit(keep, "Fix it another way")
        own = commit(row + keep, "Mark it again after that")

        # The branch knows both fixes, the second one beside another row, and marks it once more.
        branch("informed", base)
        commit(row + keep + more, "Register another test")
        self.git("cherry-pick", first, again, released)
        informed = commit(row + keep + more, "Mark the test for a third fault")

        # A release line that got one fix on two ways has one fix.
        branch("other-way", base, first)
        branch("both-ways", first)
        self.git("merge", "--no-ff", "-m", "Merge the other way", "other-way")
        both_ways = self.git("rev-parse", "HEAD")
        branch("renewed", base, first)
        renewed = commit(row + keep, "Mark it for a regression")

        # A row that a merge commit dropped has no fix that a renewal could know.
        branch("aside", base)
        branch("dropped", again)
        self.git("merge", "--no-ff", "--no-commit", "-s", "ours", "aside")
        dropped = commit(keep, "Merge and drop the row")

        # The same fix again, after a merge commit revived the row, is still one fix.
        branch("revived", first)
        self.git("merge", "--no-ff", "--no-commit", "-s", "ours", "aside")
        commit(row + keep, "Merge and revive the row")
        self.git("cherry-pick", first)
        reapplied = self.git("rev-parse", "HEAD")

        cases = (
            ("an older renewal comes in", released, obsolete, 1),
            ("an older renewal is on the target", obsolete, released, 1),
            ("a renewal after a fix of its own", first, own, 1),
            ("a renewal that knows both fixes", released, informed, 0),
            ("one fix on two ways", both_ways, renewed, 0),
            ("one fix twice in a row", reapplied, renewed, 0),
            ("dropped by a merge", dropped, renewed, 1),
        )
        for name, target, incoming, code in cases:
            with self.subTest(name):
                got = self.check_known_bugs(base, target, incoming, "replayed")
                self.assertEqual(got.returncode, code, got.stderr)
                self.assertEqual("restored a removed" in got.stderr, bool(code), got.stderr)

    def test_known_bug_check_counts_a_fix_series_on_parallel_paths_once(self):
        """Copies of a whole fix series on two merge paths are one series (#1499)."""
        (self.repo / "tests").mkdir()
        row, keep = "7 tests/sample.py::test_old\n", "8 tests/sample.py::test_keep\n"
        base = self.commit_register(row + keep, "Register the marked tests")
        drop, mark = (keep, "Drop the row"), (row + keep, "Mark the test again")
        cases = (
            ("two-titles", (drop, mark, (keep, "Drop the row again")), ()),
            ("one-title", (drop, mark, drop), ()),
            ("more-after-the-merge", (drop, mark, drop), (mark, drop)),
        )
        for case, before, after in cases:
            with self.subTest(case):
                self.check_parallel_series(case, base, before, after)

    def check_parallel_series(self, case, base, before, after):
        """Merge a copy of the series, then replay a branch that knows all of it and one that does not."""
        more = "9 tests/sample.py::test_more\n"
        self.branch_with(case, base)
        series = [self.commit_register(*edit) for edit in before]
        self.branch_with(f"{case}-copy", base, *series)
        self.git("switch", case)
        self.git("merge", "--no-ff", "-m", "Merge the copy", f"{case}-copy")
        series += [self.commit_register(*edit) for edit in after]
        released = self.git("rev-parse", "HEAD")

        for name, picks, code in (("informed", series, 0), ("obsolete", series[:-1], 1)):
            self.branch_with(f"{case}-{name}", base, *picks)
            row = self.git("show", f"{base}:tests/known_bugs.txt") + "\n"
            incoming = self.commit_register(row + more, "Mark the test for one more fault")
            self.git("switch", "-c", f"{case}-{name}-replayed", incoming)
            self.git("rebase", "--onto", released, base)
            self.git("merge-base", "--is-ancestor", released, "HEAD")
            self.assertIn(row.splitlines()[0], self.git("show", "HEAD:tests/known_bugs.txt"))
            for sides in ((released, incoming), (incoming, released)):
                got = self.check_known_bugs(base, *sides, "HEAD")
                self.assertEqual(got.returncode, code, f"{name}: {got.stderr}")
                self.assertEqual("restored a removed" in got.stderr, bool(code), got.stderr)

    def test_known_bug_check_tells_two_fixes_with_the_same_title_apart(self):
        """Another change by the same author in the same second is another fix (#1513)."""
        (self.repo / "tests").mkdir()
        row, keep = "7 tests/sample.py::test_old\n", "8 tests/sample.py::test_keep\n"
        self.env["GIT_AUTHOR_DATE"] = "2026-01-02T03:04:05Z"

        def commit(code, register, message):
            (self.repo / "sample.py").write_text(code, encoding="utf-8")
            self.git("add", "sample.py")
            return self.commit_register(register, message)

        # The same lines at two places: git's patch id is one for a change to either.
        old = "    a = 1\n    b = 2\n    c = 3\n    return 0\n    # one\n    # two\n    # three\n"
        new = old.replace("return 0", "return 1")
        functions = "def first():\n{}\n\ndef second():\n{}"
        branches = "def first():\n{}\n\n    # Then the same again.\n{}"
        moved = "def second():\n{}"
        short = "if ready:\n    start()\n"
        cases = (
            ("other-code", short, short + "    stop()\n", ["if ready:\n    begin()\n"]),
            ("other-indent", short, short + "    stop()\n", [short + "stop()\n"]),
            *(
                (name, text.format(old, old), text.format(new, old), [text.format(old, new)])
                for name, text in (("other-function", functions), ("same-function", branches))
            ),
            (
                "moved",
                "def first():\n" + old,
                "def first():\n" + new,
                [moved.format(old), moved.format(new)],
            ),
        )
        for case, code, first_code, (*earlier, other_code) in cases:
            with self.subTest(case):
                base = commit(code, row + keep, f"Register the marked tests of {case}")
                self.branch_with(f"{case}-line", base)
                first = commit(first_code, keep, "Fix the marked test")
                self.commit_register(row + keep, "Mark the test again")
                self.branch_with(f"{case}-other", base)
                for text in earlier:
                    commit(text, row + keep, "Move the code")
                commit(other_code, keep, "Fix the marked test")
                self.git("switch", f"{case}-line")
                self.git("merge", "--no-commit", "-s", "ours", f"{case}-other")
                released = self.commit_register(keep, "Merge the other fix")

                self.branch_with(f"{case}-stale", base, first)
                stale = self.commit_register(
                    row + keep + "9 tests/sample.py::test_more\n",
                    "Mark the test for a second fault",
                )
                self.git("switch", "-c", f"{case}-replayed", stale)
                self.git("rebase", "--onto", released, base)
                self.assertIn(row, self.git("show", "HEAD:tests/known_bugs.txt"))
                for sides in ((released, stale), (stale, released)):
                    got = self.check_known_bugs(base, *sides, "HEAD")
                    self.assertEqual(got.returncode, 1, got.stderr)
                    self.assertIn("restored a removed known-bug entry", got.stderr)

        # A copy of the fix further down in the file is the same fix: line numbers are no place.
        text = functions.format(old, old)
        submodule = ("update-index", "--add", "--cacheinfo")
        self.git(*submodule, f"160000,{'1' * 40},engine")
        base = commit(text, row + keep, "Register the marked tests of a copy")
        self.branch_with("copy-line", base)
        self.git(*submodule, f"160000,{'2' * 40},engine")
        released = commit(functions.format(old, new), keep, "Fix the marked test")
        self.branch_with("copy-renewed", base)
        commit("import os\n\n\n" + text, row + keep, "Add lines above")
        self.git("cherry-pick", released)
        renewed = self.commit_register(row + keep, "Mark the test again")
        for sides in ((released, renewed), (renewed, released)):
            got = self.check_known_bugs(base, *sides, "HEAD")
            self.assertEqual(got.returncode, 0, got.stderr)

    def test_known_bug_check_refuses_an_unreadable_result(self):
        result = self.check_known_bugs(self.base, self.base, self.base, "f" * 40)

        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("Could not verify the release queue input.", result.stderr)

    def test_audit_rejects_personal_author_committer_and_trailer(self):
        self.assertEqual(self.audit(self.base).returncode, 1)
        self.git("commit", "--quiet", "--allow-empty", "-m", "Green", "-m", "Ragon-Tokens: 0")
        green = self.git("rev-parse", "HEAD")
        self.assertEqual(self.audit(green).stdout.strip(), "Audited 1 commits.")
        for field, trailer, identity in (
            ("author", "", {"GIT_AUTHOR_NAME": "Fixture User"}),
            ("committer", "", {"GIT_COMMITTER_EMAIL": "fixture-user@example.invalid"}),
            ("trailer", "Co-authored-by: Fixture User <fixture-user@example.invalid>", {}),
        ):
            with self.subTest(field=field):
                self.git("reset", "--quiet", "--hard", green)
                args = ["-m", trailer] if trailer else []
                self.git("commit", "--quiet", "--allow-empty", "-m", "Red", *args, **identity)
                self.git("commit", "--quiet", "--allow-empty", "-m", "Follow-up")
                result = self.audit(self.git("rev-parse", "HEAD"))
                self.assertEqual(result.returncode, 1)
                self.assertIn(f"unapproved {field}", result.stderr)
                self.assertNotIn("Fixture User", result.stderr)
                self.assertNotIn("fixture-user@example.invalid", result.stderr)

    def test_audit_accepts_github_merge_titles(self):
        green = self.git("commit-tree", self.tree, "-p", self.base, "-m", "Green")
        merge_title = "Merge pull request #7 from dreamference/r12/test"
        for title in (
            "ci: add a proof",
            "fix(queue)!: verify the pull request",
            "docs: describe the queue\n\nRagon-Tokens: 0\nMade-with: ragon",
        ):
            with self.subTest(title=title):
                merged = self.git(
                    "commit-tree",
                    self.tree,
                    "-p",
                    self.base,
                    "-p",
                    green,
                    "-m",
                    merge_title,
                    "-m",
                    title,
                )
                result = self.audit(merged)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.strip(), "Audited 2 commits.")

    def test_audit_rejects_misplaced_attribution_and_invalid_trailers(self):
        for line in (
            "  cO-aUtHoReD-bY : fixture@example.invalid",
            "Signed-off-by: fixture@example.invalid",
            "Reviewed-by: fixture@example.invalid",
            "Acked-by: fixture@example.invalid",
            "Tested-by: fixture@example.invalid",
            "Reported-by: fixture@example.invalid",
            "Helped-by: fixture@example.invalid",
            "Build-session: fixture@example.invalid",
            "Generated with fixture@example.invalid",
            "Generated by fixture@example.invalid",
            "Build attribution \U0001f916 fixture@example.invalid",
            "Ragon-Tokens: 0",
        ):
            with self.subTest(line=line):
                red = self.git(
                    "commit-tree",
                    self.tree,
                    "-p",
                    self.base,
                    "-m",
                    "Red",
                    "-m",
                    line,
                    "-m",
                    "Summary.",
                )
                result = self.audit(red)
                self.assertEqual(result.returncode, 1)
                self.assertIn("unapproved trailer", result.stderr)
                self.assertNotIn("fixture@example.invalid", result.stderr)

        for trailer in (
            "Custom: value",
            "Made-with: fixture",
            "Ragon-Tokens: -1",
            "Ragon-Tokens: 0\n extra",
        ):
            with self.subTest(trailer=trailer):
                red = self.git(
                    "commit-tree", self.tree, "-p", self.base, "-m", "Red", "-m", trailer
                )
                self.assertIn("unapproved trailer", self.audit(red).stderr)

    def test_audit_allows_only_matching_bot_identities(self):
        with self.subTest(identity="bot"):
            head = self.git(
                "commit-tree",
                self.tree,
                "-p",
                self.base,
                "-m",
                "Green",
                GIT_AUTHOR_NAME=BOT_NAME,
                GIT_AUTHOR_EMAIL=BOT_EMAIL,
            )
            self.assertIn("unapproved author", self.audit(head).stderr)
            self.assertEqual(self.audit(head, "--allow-identity", BOT).returncode, 0)
        for name, email in (
            ("Fixture User", "fixture@example.invalid"),
            (BOT_NAME, "123+other-ci[BOT]@users.noreply.github.com"),
            (BOT_NAME, "fixture@example.invalid"),
        ):
            with self.subTest(name=name, email=email):
                red = self.git(
                    "commit-tree",
                    self.tree,
                    "-p",
                    self.base,
                    "-m",
                    "Red",
                    GIT_AUTHOR_NAME=name,
                    GIT_AUTHOR_EMAIL=email,
                )
                result = self.audit(red, "--allow-identity", f"{name} <{email}>")
                self.assertEqual(result.returncode, 1)
                self.assertIn("Unapproved --allow-identity", result.stderr)
                self.assertNotIn(email, result.stderr)

    def test_audit_checks_each_available_denylist_without_echoing_matches(self):
        key_dir = self.repo / "team-bots"
        key_dir.mkdir()
        self.env["DREAMFERENCE_TEAM_BOTS_DIR"] = str(key_dir)
        team_list = key_dir / "denylist.txt"
        anonymity_list = self.repo / "anonymity-denylist.txt"
        for denylist, term, field, author, committer, message in (
            (team_list, "fixture-ci", "author", BOT, release_queue.GITHUB_IDENTITY, "Green"),
            (
                anonymity_list,
                "fixture-ci",
                "committer",
                release_queue.GITHUB_IDENTITY,
                BOT,
                "Green",
            ),
            (
                anonymity_list,
                "fixture-marker",
                "message",
                release_queue.GITHUB_IDENTITY,
                release_queue.GITHUB_IDENTITY,
                "Mention fixture-marker here",
            ),
        ):
            with self.subTest(denylist=denylist.name, field=field):
                denylist.write_text(f"{term}\n")
                author_name, author_email = author[:-1].split(" <")
                committer_name, committer_email = committer[:-1].split(" <")
                red = self.git(
                    "commit-tree",
                    self.tree,
                    "-p",
                    self.base,
                    "-m",
                    message,
                    GIT_AUTHOR_NAME=author_name,
                    GIT_AUTHOR_EMAIL=author_email,
                    GIT_COMMITTER_NAME=committer_name,
                    GIT_COMMITTER_EMAIL=committer_email,
                )
                result = self.audit(red, "--allow-identity", BOT)
                self.assertEqual(result.returncode, 1)
                self.assertIn("denylist check failed", result.stderr)
                self.assertNotIn(term, result.stderr)
                denylist.unlink()
