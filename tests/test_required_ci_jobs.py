"""Replay missing and skipped required jobs without contacting GitHub."""

from __future__ import annotations

import json
import subprocess
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from typing import Final
from unittest.mock import patch

import yaml

from scripts import required_ci_jobs as required_ci

WORKFLOWS: Final = Path(__file__).resolve().parents[1] / ".github" / "workflows"
HEAD: Final = "a" * 40
WORKFLOW: Final = ".github/workflows/test-fixture.yml"
RUN_ENDPOINT: Final = "repos/example/project/actions/runs/42"
JOBS_ENDPOINT: Final = f"{RUN_ENDPOINT}/attempts/2/jobs?per_page=100"
LANDING_ARGS: Final = [
    "required_ci_jobs.py", "landing", "--repo", "example/project", "--head", HEAD,
    "--run-id", "42", "--workflow", WORKFLOW, "--require", "desktop",
    "--require", "python",
]  # fmt: skip


def job(name: str) -> dict[str, str | int | None]:
    """Create a completed job in the fixture's current attempt."""
    return {
        "name": name,
        "head_sha": HEAD,
        "run_id": 42,
        "run_attempt": 2,
        "status": "completed",
        "conclusion": "success",
        "runner_id": 7,
    }


def workflow(name: str) -> dict:
    """Load a checked-in workflow without executing it."""
    return yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))


def release_defaults() -> dict:
    """Read the default candidate build inputs from the workflow under test."""
    definitions = workflow("release-build.yml")[True]["workflow_call"]["inputs"]
    return {
        name: definition["default"]
        for name, definition in definitions.items()
        if "default" in definition
    }


def replay_landing(
    desktop: dict | None, *, override: dict | None = None, latest_attempt: int = 2
) -> tuple[int, str]:
    """Check a hosted run that reports overall green."""
    run = {
        "head_sha": HEAD,
        "path": WORKFLOW,
        "status": "completed",
        "conclusion": "success",
        "run_attempt": 2,
        **(override or {}),
    }
    # The required desktop job can be on a later page. The first page always contains Python.
    pages = [{"jobs": [job("python")]}, {"jobs": [desktop] if desktop else []}]

    def api(endpoint: str, *, paginate: bool = False) -> dict | list:
        if endpoint == JOBS_ENDPOINT and paginate:
            return pages
        if endpoint == RUN_ENDPOINT and not paginate:
            return run_calls.pop(0)
        raise AssertionError(endpoint)

    run_calls = [run, {**run, "run_attempt": latest_attempt}]
    errors = StringIO()
    with (
        patch.object(sys, "argv", LANDING_ARGS),
        patch.object(required_ci, "api_json", side_effect=api),
        redirect_stdout(StringIO()),
        redirect_stderr(errors),
    ):
        result = required_ci.main()
    return result, errors.getvalue()


class TestRequiredCIJobs(unittest.TestCase):
    """Cover both gate modes and candidate workflow wiring."""

    def test_landing_refuses_skipped_missing_and_unassigned_jobs(self) -> None:
        self.assertEqual(replay_landing(job("desktop")), (0, ""))
        for desktop, reason in (
            (None, "desktop: missing"),
            ({**job("desktop"), "conclusion": "skipped"}, "completed / skipped"),
            ({**job("desktop"), "status": "queued", "conclusion": None}, "queued / no conclusion"),
            ({**job("desktop"), "runner_id": None}, "no runner was assigned"),
        ):
            with self.subTest(reason=reason):
                result, errors = replay_landing(desktop)
                self.assertEqual(result, 1)
                self.assertIn(reason, errors)

    def test_landing_refuses_stale_or_unrelated_workflow_evidence(self) -> None:
        desktop = job("desktop")
        for override in ({"head_sha": "b" * 40}, {"path": ".github/workflows/other.yml"}):
            with self.subTest(override=override):
                self.assertEqual(replay_landing(desktop, override=override)[0], 1)
        self.assertEqual(replay_landing({**desktop, "run_attempt": 1})[0], 1)
        self.assertEqual(replay_landing(desktop, latest_attempt=3)[0], 1)

    def test_candidate_rejects_a_missing_or_skipped_desktop_matrix_leg(self) -> None:
        inputs = release_defaults()
        inputs.update({"skip_release_notes": True, "build_clients": True})
        expected = required_ci.release_build_jobs(
            inputs, mac_engine_staged="", windows_runner_configured=False
        )
        arm = "build / desktop (arm64)"
        x64 = "build / desktop (amd64)"
        self.assertIn(arm, expected)
        self.assertIn(x64, expected)
        self.assertNotIn("build / windows / Node engine - windows-gfx1151", expected)
        records = [job(name) for name in expected if name != x64]
        env = {
            "BUILD_INPUTS": json.dumps(inputs),
            "MAC_ENGINE_STAGED": "",
            "WINDOWS_RUNNER_CONFIGURED": "false",
            "GITHUB_REPOSITORY": "example/project",
            "GITHUB_SHA": HEAD,
            "GITHUB_RUN_ID": "42",
            "GITHUB_RUN_ATTEMPT": "2",
        }
        for extra, code, message in (
            ([], 1, f"{x64}: missing"),
            ([{**job(x64), "conclusion": "skipped"}], 1, f"{x64}: completed / skipped"),
            ([job(x64)], 0, ""),
        ):
            with self.subTest(message=message):
                errors = StringIO()
                with (
                    patch.object(sys, "argv", ["required_ci_jobs.py", "release-build"]),
                    patch.dict("os.environ", env, clear=True),
                    patch.object(
                        required_ci, "api_json", return_value=[{"jobs": records}, {"jobs": extra}]
                    ) as api,
                    redirect_stdout(StringIO()),
                    redirect_stderr(errors),
                ):
                    self.assertEqual(required_ci.main(), code)
                api.assert_called_once_with(JOBS_ENDPOINT, paginate=True)
                self.assertIn(message, errors.getvalue())

    def test_candidate_requires_planned_jobs_and_allows_staging_alternatives(self) -> None:
        inputs = release_defaults()
        inputs.update({"build_clients": True, "build_ide_extension": True})
        expected = required_ci.release_build_jobs(
            inputs, mac_engine_staged="false", windows_runner_configured=True
        )
        self.assertIn("build / windows / Node engine - windows-gfx1151", expected)
        self.assertIn("build / mac-engine / Mac engine (Apple silicon)", expected)
        self.assertIn("build / desktop-mac / Mac preview - arm64", expected)
        self.assertIn("build / ide-extension / vsix", expected)
        self.assertNotIn("build / ide-extension / open-vsx", expected)
        locales = workflow("release-build.yml")["jobs"]["release-note-row"]["strategy"]["matrix"][
            "locale"
        ]
        self.assertEqual(
            {name for name in expected if name.startswith("build / release-note-row (")},
            {f"build / release-note-row ({locale})" for locale in locales},
        )
        inputs.update({"client_targets": '["x86_64-unknown-linux-gnu"]', "dmg_arches": "[]"})
        staged = required_ci.release_build_jobs(
            inputs, mac_engine_staged="true", windows_runner_configured=False
        )
        self.assertIn("build / mac-engine / Mac engine (staged or built)", staged)
        self.assertNotIn("build / mac-engine / Mac engine (Apple silicon)", staged)
        self.assertFalse(any(name.startswith("build / desktop-mac /") for name in staged))
        self.assertEqual(
            {name for name in staged if name.startswith("build / ragon-clients /")},
            {"build / ragon-clients / x86_64-unknown-linux-gnu"},
        )

    def test_candidate_and_dry_run_share_the_build_gate(self) -> None:
        jobs = workflow("release-build.yml")["jobs"]
        gate = jobs["required-jobs"]
        self.assertEqual(set(gate["needs"]), set(jobs) - {"required-jobs"})
        self.assertEqual(gate["if"], "${{ always() }}")
        self.assertEqual(
            gate["steps"][-1]["run"], "python3 scripts/required_ci_jobs.py release-build"
        )
        for name in ("release.yml", "release-dry-run.yml"):
            caller = workflow(name)["jobs"]
            self.assertEqual(caller["build"]["uses"], "./.github/workflows/release-build.yml")
            self.assertEqual(
                caller["suites"]["uses"], "./.github/workflows/release-check-suites.yml"
            )
        release = workflow("release.yml")["jobs"]
        self.assertIn(
            "!inputs.build_ragon && needs.suites.result == 'skipped'", release["release"]["if"]
        )

    def test_node_suite_gate_refuses_every_result_except_success(self) -> None:
        gate = workflow("release-check-suites.yml")["jobs"]["required-suites"]
        self.assertEqual(gate["needs"], ["suites"])
        self.assertEqual(gate["if"], "${{ always() }}")
        self.assertEqual(gate["env"]["SUITES_RESULT"], "${{ needs.suites.result }}")
        for status in ("success", "skipped", "failure", "cancelled", ""):
            with self.subTest(status=status):
                result = subprocess.run(
                    ["bash", "-c", gate["steps"][0]["run"]],
                    env={"SUITES_RESULT": status},
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, int(status != "success"))

    def test_candidate_rejects_a_dispatch_that_disables_core_jobs(self) -> None:
        steps = workflow("release.yml")["jobs"]["validate"]["steps"]
        step = next(s for s in steps if s.get("name") == "Require the core CI jobs for candidates")
        self.assertEqual(step["if"], "${{ inputs.prerelease || inputs.draft }}")
        enabled = dict.fromkeys(("RUN_TESTS", "BUILD_RAGON", "BUILD_DESKTOP"), "true")
        for disabled in ("", *enabled):
            with self.subTest(disabled=disabled):
                env = {**enabled, **({disabled: "false"} if disabled else {})}
                result = subprocess.run(
                    ["bash", "-c", step["run"]], env=env, capture_output=True, check=False
                )
                self.assertEqual(result.returncode, int(bool(disabled)))
