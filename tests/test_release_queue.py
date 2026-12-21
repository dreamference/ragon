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
        self.assertEqual(rules["merge_queue"]["max_entries_to_build"], 1)
        self.assertEqual(rules["merge_queue"]["max_entries_to_merge"], 1)

    def test_audit_rejects_personal_author_committer_and_trailer(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            env = {
                "PATH": os.environ["PATH"],
                "HOME": tmp,
                "GIT_CONFIG_NOSYSTEM": "1",
                "GIT_AUTHOR_NAME": "GitHub",
                "GIT_AUTHOR_EMAIL": "noreply@github.com",
                "GIT_COMMITTER_NAME": "GitHub",
                "GIT_COMMITTER_EMAIL": "noreply@github.com",
            }

            def git(*args, **identity):
                return subprocess.run(
                    ["git", *args],
                    env=env | identity,
                    cwd=repo,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()

            def audit(base, head):
                return subprocess.run(
                    [sys.executable, str(SCRIPT), "audit", base, head],
                    cwd=repo,
                    env=env,
                    text=True,
                    capture_output=True,
                    check=False,
                )

            git("init", "--quiet")
            git("commit", "--quiet", "--allow-empty", "-m", "Base")
            base = git("rev-parse", "HEAD")
            self.assertEqual(audit(base, base).returncode, 1)
            git("commit", "--quiet", "--allow-empty", "-m", "Green", "-m", "Ragon-Tokens: 0")
            green = git("rev-parse", "HEAD")
            self.assertEqual(audit(base, green).stdout.strip(), "Audited 1 commits.")
            for field, trailer, identity in (
                ("author", "", {"GIT_AUTHOR_NAME": "Fixture User"}),
                ("committer", "", {"GIT_COMMITTER_EMAIL": "fixture-user@example.invalid"}),
                ("trailer", "Co-authored-by: Fixture User <fixture-user@example.invalid>", {}),
            ):
                with self.subTest(field=field):
                    git("reset", "--quiet", "--hard", green)
                    args = ["-m", trailer] if trailer else []
                    git("commit", "--quiet", "--allow-empty", "-m", "Red", *args, **identity)
                    git("commit", "--quiet", "--allow-empty", "-m", "Follow-up")
                    result = audit(base, git("rev-parse", "HEAD"))
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(f"unapproved {field}", result.stderr)
                    self.assertNotIn("Fixture User", result.stderr)
                    self.assertNotIn("fixture-user@example.invalid", result.stderr)
