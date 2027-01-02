"""Replay missing and skipped required jobs without contacting GitHub."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from itertools import product
from pathlib import Path
from types import SimpleNamespace
from typing import Final
from unittest.mock import patch

import pytest
import yaml

from scripts import required_ci_jobs as required_ci

ROOT: Final = Path(__file__).resolve().parents[1]
WORKFLOWS: Final = ROOT / ".github" / "workflows"
SCRIPT: Final = "scripts/required_ci_jobs.py"
HEAD: Final = "a" * 40
WORKFLOW: Final = "rust-lint.yml"
SECOND_WORKFLOW: Final = "search-service-conformance.yml"
COVERAGE_WORKFLOW: Final = "coverage-change.yml"
CTEST: Final = "engine-ctest.yml"
CHAT: Final = "engine-chat.yml"
SERVER_BUILD: Final = "Pinned server build and contract list (no GPU)"
HAND_RUN: Final = "Recorded GB10 run of the pinned server"
REQUEST: Final = 7
MERGE: Final = "d" * 40
RUST_JOB: Final = "lint (ragon-web-rs)"
RUN_ENDPOINT: Final = "repos/example/project/actions/runs/42"
JOBS_ENDPOINT: Final = f"{RUN_ENDPOINT}/attempts/2/jobs?per_page=100"
LANDING_ARGS: Final = [
    "required_ci_jobs.py",
    "landing",
    "--repo",
    "example/project",
    "--head",
    HEAD,
]


def numbered(event: str) -> list[str]:
    """The argument that names the landing's pull request, where there is one."""
    return ["--pull-request", str(REQUEST)] if event == "pull_request" else []


def title(event: str, merge: str, number: int = REQUEST) -> str:
    """The name GitHub shows for a run of this event, as the workflows' `run-name` makes it."""
    return f"{event} {number if event == 'pull_request' else 'none'} {merge}"


def job(name: str) -> dict:
    """Create a completed job, with its sign-in steps, in the fixture's current attempt."""
    return {
        "name": name,
        "head_sha": HEAD,
        "run_id": 42,
        "run_attempt": 2,
        "status": "completed",
        "conclusion": "success",
        "runner_id": 7,
        "steps": [
            {"name": step, "status": "completed", "conclusion": "success"}
            for _platform, start, steps in required_ci.SIGNIN_ROWS
            if name == start or (start.endswith((" ", "(")) and name.startswith(start))
            for step in steps
        ],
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


def replay_release(
    records: list[dict], inputs: dict, more_env: dict[str, str] | None = None
) -> tuple[int, str, str]:
    """Run the release-build check on the given jobs and return its exit code and output."""
    env = {
        "BUILD_INPUTS": json.dumps(inputs),
        "MAC_ENGINE_STAGED": "",
        "WINDOWS_RUNNER_CONFIGURED": "false",
        "GITHUB_REPOSITORY": "example/project",
        "GITHUB_SHA": HEAD,
        "GITHUB_RUN_ID": "42",
        "GITHUB_RUN_ATTEMPT": "2",
    } | (more_env or {})
    output, errors = StringIO(), StringIO()
    with (
        patch.object(sys, "argv", ["required_ci_jobs.py", "release-build"]),
        patch.dict("os.environ", env, clear=True),
        patch.object(
            required_ci, "api_json", return_value=[{"total_count": len(records), "jobs": records}]
        ),
        redirect_stdout(output),
        redirect_stderr(errors),
    ):
        code = required_ci.main()
    return code, output.getvalue(), errors.getvalue()


def replay_landing(
    rust_job: dict | None,
    *,
    override: dict | None = None,
    latest_attempt: int = 2,
    no_second_run: bool = False,
    incomplete: bool = False,
    event: str = "merge_group",
) -> tuple[int, str]:
    """Run the CLI against hosted workflows; the first two claim overall success."""
    changed = dict(override or {})
    coverage = changed.pop("coverage", "success")
    run = {
        "id": 42,
        "head_sha": HEAD,
        "path": f".github/workflows/{WORKFLOW}",
        "event": event,
        "status": "completed",
        "conclusion": "success",
        "run_attempt": 2,
        "display_title": title(event, MERGE),
        **changed,
    }
    second = {**run, "id": 43, "path": f".github/workflows/{SECOND_WORKFLOW}"}
    third = {
        **run,
        "id": 44,
        "path": f".github/workflows/{COVERAGE_WORKFLOW}",
        "conclusion": coverage,
    }
    rust_jobs = [
        job(name)
        for name in (
            "lint (ragon-code-rs)",
            "lint (ragon-docs-rs)",
            "lint (ragon-docs-rs/eval/rustpdf)",
            "lint-watchdog",
        )
    ]
    total = len(rust_jobs) + int(rust_job is not None) + int(incomplete)

    def api(endpoint: str, *, paginate: bool = False) -> list:
        assert paginate
        if endpoint == JOBS_ENDPOINT:
            return [
                {"total_count": total, "jobs": rust_jobs},
                {"total_count": total, "jobs": [rust_job] if rust_job else []},
            ]
        if endpoint == "repos/example/project/actions/runs/43/attempts/2/jobs?per_page=100":
            return [{"total_count": 1, "jobs": [{**job("conformance"), "run_id": 43}]}]
        if endpoint in pages:
            return [pages[endpoint]]
        if endpoint == f"repos/example/project/actions/workflows/{WORKFLOW}/runs?{query}":
            workflow_run = run_calls.pop(0)
            return [{"total_count": 1, "workflow_runs": [workflow_run]}]
        if endpoint == f"repos/example/project/actions/workflows/{SECOND_WORKFLOW}/runs?{query}":
            return [
                {
                    "total_count": int(not no_second_run),
                    "workflow_runs": [] if no_second_run else [second],
                }
            ]
        raise AssertionError(endpoint)

    query = f"head_sha={HEAD}&event={event}&per_page=100"
    pages = {}
    for hosted in (
        third,
        {**run, "id": 45, "path": f".github/workflows/{CTEST}"},
        {**run, "id": 46, "path": f".github/workflows/{CHAT}"},
    ):
        number, name = hosted["id"], Path(hosted["path"]).name
        listed = [
            {**job(required), "run_id": number} for required in required_ci.LANDING_JOBS[name]
        ]
        actions = "repos/example/project/actions"
        pages[f"{actions}/workflows/{name}/runs?{query}"] = {
            "total_count": 1,
            "workflow_runs": [hosted],
        }
        pages[f"{actions}/runs/{number}/attempts/2/jobs?per_page=100"] = {
            "total_count": len(listed),
            "jobs": listed,
        }
    run_calls = [run, {**run, "run_attempt": latest_attempt}]
    errors = StringIO()
    with (
        patch.object(
            sys,
            "argv",
            [*LANDING_ARGS, "--event", event, "--merge", MERGE, *numbered(event)],
        ),
        patch.object(required_ci, "api_json", side_effect=api),
        redirect_stdout(StringIO()),
        redirect_stderr(errors),
    ):
        result = required_ci.main()
    return result, errors.getvalue()


class TestRequiredCIJobs(unittest.TestCase):
    """Cover both gate modes and candidate workflow wiring."""

    def test_landing_refuses_skipped_missing_and_unassigned_jobs(self) -> None:
        self.assertEqual(replay_landing(job(RUST_JOB)), (0, ""))
        for desktop, reason in (
            (None, f"{RUST_JOB}: missing"),
            ({**job(RUST_JOB), "conclusion": "skipped"}, "completed / skipped"),
            ({**job(RUST_JOB), "status": "queued", "conclusion": None}, "queued / no conclusion"),
            ({**job(RUST_JOB), "runner_id": None}, "no runner was assigned"),
        ):
            with self.subTest(reason=reason):
                result, errors = replay_landing(desktop)
                self.assertEqual(result, 1)
                self.assertIn(reason, errors)

    def test_landing_refuses_stale_or_unrelated_workflow_evidence(self) -> None:
        desktop = job(RUST_JOB)
        for override in ({"head_sha": "b" * 40}, {"path": ".github/workflows/other.yml"}):
            with self.subTest(override=override):
                self.assertEqual(replay_landing(desktop, override=override)[0], 1)
        self.assertEqual(replay_landing({**desktop, "run_attempt": 1})[0], 1)
        self.assertEqual(replay_landing(desktop, latest_attempt=3)[0], 1)
        self.assertEqual(replay_landing(desktop, override={"event": "push"})[0], 1)

    def test_landing_refuses_a_missing_workflow_or_partial_listing(self) -> None:
        for missing, partial, message in (
            (True, False, f"missing or incomplete: {SECOND_WORKFLOW}"),
            (False, True, "response was incomplete"),
        ):
            with self.subTest(message=message):
                status, errors = replay_landing(
                    job(RUST_JOB), no_second_run=missing, incomplete=partial
                )
                self.assertEqual(status, 1)
                self.assertIn(message, errors)

    def test_a_red_coverage_check_stops_the_landing(self) -> None:
        code, errors = replay_landing(
            job(RUST_JOB), event="pull_request", override={"coverage": "failure"}
        )
        self.assertEqual(code, 1)
        self.assertIn(f"{COVERAGE_WORKFLOW}: workflow concluded failure", errors)

    def test_pull_request_proof_uses_the_pull_request_event(self) -> None:
        self.assertEqual(replay_landing(job(RUST_JOB), event="pull_request"), (0, ""))
        self.assertEqual(
            replay_landing(job(RUST_JOB), event="pull_request", override={"event": "merge_group"})[
                0
            ],
            1,
        )

    def test_merge_queue_runs_landing_gate_and_every_required_workflow(self) -> None:
        gate = workflow("landing-required-ci.yml")
        trigger = {"branches": ["next/0.9.12"], "types": ["checks_requested"]}
        self.assertEqual(gate[True]["merge_group"], trigger)
        self.assertEqual(gate[True]["pull_request"], {"branches": ["next/0.9.12"]})
        self.assertEqual(gate["jobs"]["required-jobs"]["name"], "Landing required jobs")
        step = gate["jobs"]["required-jobs"]["steps"][-1]
        self.assertIn(
            'scripts/required_ci_jobs.py landing --repo "$GITHUB_REPOSITORY" --head "$PROOF_HEAD"',
            step["run"],
        )
        self.assertIn('--event "$GITHUB_EVENT_NAME"', step["run"])
        self.assertEqual(
            step["env"]["PROOF_HEAD"], "${{ github.event.pull_request.head.sha || github.sha }}"
        )
        required = {WORKFLOW, SECOND_WORKFLOW, COVERAGE_WORKFLOW, CTEST, CHAT}
        self.assertEqual(set(required_ci.LANDING_JOBS), required)
        for name in required:
            self.assertEqual(workflow(name)[True]["merge_group"], trigger)
        # A pull request the coverage check skips by path would wait here for ever.
        self.assertIsNone(workflow(COVERAGE_WORKFLOW)[True]["pull_request"])
        [check] = workflow(COVERAGE_WORKFLOW)["jobs"].values()
        self.assertEqual(required_ci.LANDING_JOBS[COVERAGE_WORKFLOW], (check["name"],))
        for name in (CTEST, CHAT):
            jobs = workflow(name)["jobs"].items()
            self.assertEqual(
                set(required_ci.LANDING_JOBS[name]), {job.get("name", key) for key, job in jobs}
            )
        # The gate outlasts the longest job it waits for, and its own limit outlasts the wait.
        limits = [
            hosted["timeout-minutes"]
            for name in required
            for hosted in workflow(name)["jobs"].values()
            if "timeout-minutes" in hosted
        ]
        wait = int(step["run"].split("--wait-seconds ")[1].split()[0])
        self.assertGreater(wait, 60 * max(limits))
        self.assertGreater(60 * gate["jobs"]["required-jobs"]["timeout-minutes"], wait)
        self.assertIn('--base "$BASE_SHA"', step["run"])
        self.assertIn('--pull-request "$PULL_REQUEST"', step["run"])
        self.assertEqual(step["env"]["BASE_SHA"], "${{ github.event.merge_group.base_sha }}")
        self.assertEqual(step["env"]["PULL_REQUEST"], "${{ github.event.pull_request.number }}")
        self.assertIn('--merge "$GITHUB_SHA"', step["run"])
        # The gate and both `select` jobs judge the same merge, with the whole history: a merge group may
        # hold many commits, and a base that is not there counts as a change of the engine.
        for hosted in (
            gate["jobs"]["required-jobs"],
            workflow(CTEST)["jobs"]["select"],
            workflow(CHAT)["jobs"]["select"],
        ):
            checkout = hosted["steps"][0]["with"]
            self.assertNotIn("ref", checkout)
            self.assertEqual(checkout["fetch-depth"], 0)
            self.assertEqual(checkout["sparse-checkout"].split(), [f"/{SCRIPT}"])
        # Without a path filter a pull request always starts them, so a missing run is always a fault.
        for name in (CTEST, CHAT):
            self.assertIsNone(workflow(name)[True]["pull_request"])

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
                        required_ci,
                        "api_json",
                        return_value=[
                            {"total_count": len(records) + len(extra), "jobs": records},
                            {"total_count": len(records) + len(extra), "jobs": extra},
                        ],
                    ) as api,
                    redirect_stdout(StringIO()),
                    redirect_stderr(errors),
                ):
                    self.assertEqual(required_ci.main(), code)
                api.assert_called_once_with(JOBS_ENDPOINT, paginate=True)
                self.assertIn(message, errors.getvalue())

    def test_release_check_has_a_sign_in_row_per_platform(self) -> None:
        inputs = release_defaults()
        inputs.update({"skip_release_notes": True, "build_clients": True, "build_windows": True})
        planned = required_ci.release_build_jobs(
            inputs, mac_engine_staged="", windows_runner_configured=False
        )
        code, out, _errors = replay_release([job(name) for name in planned], inputs)
        self.assertEqual(code, 0)
        for platform in ("Web", "Linux app", "Windows app", "Mac app"):
            self.assertIn(f"Sign-in on {platform}: passed\n", out)
        rows = (
            ("build / ragon", "Web"),
            ("build / desktop (amd64)", "Linux app"),
            ("build / windows / Desktop app - x86_64-pc-windows-msvc", "Windows app"),
            ("build / desktop-mac / Mac preview - x64", "Mac app"),
        )
        results = ("missing", "skipped", "failure", "cancelled")
        for (name, platform), result in product(rows, results):
            with self.subTest(name=name, result=result):
                records = [job(planned_name) for planned_name in planned]
                steps = next(record for record in records if record["name"] == name)["steps"]
                broken = steps.pop()
                if result != "missing":
                    steps.append({**broken, "conclusion": result})
                code, out, errors = replay_release(records, inputs)
                self.assertEqual(code, 1)
                self.assertIn(f"Sign-in on {platform}: failed\n", out)
                refusal = f"Sign-in on {platform}: {name}: {broken['name']}: {result}\n"
                self.assertIn(refusal, errors)

    def test_a_platform_left_out_of_the_build_has_no_sign_in_verdict(self) -> None:
        inputs = release_defaults()
        inputs.update({"skip_release_notes": True, "build_clients": True, "build_windows": False})
        planned = required_ci.release_build_jobs(
            inputs, mac_engine_staged="", windows_runner_configured=False
        )
        code, out, _errors = replay_release([job(name) for name in planned], inputs)
        self.assertEqual(code, 0)
        self.assertIn("Sign-in on Windows app: not built in this run\n", out)

    def test_every_sign_in_row_is_a_real_step_of_its_platforms_job(self) -> None:
        jobs = {
            "Web": ("release-build.yml", "ragon"),
            "Linux app": ("release-build.yml", "desktop"),
            "Windows app": ("windows.yml", "desktop"),
            "Mac app": ("mac-preview.yml", "build"),
        }
        self.assertEqual({row[0] for row in required_ci.SIGNIN_ROWS}, set(jobs))
        rows = [(row[0], name) for row in required_ci.SIGNIN_ROWS for name in row[2]]
        for platform, name in rows:
            file, key = jobs[platform]
            with self.subTest(platform=platform, step=name):
                steps = workflow(file)["jobs"][key]["steps"]
                [step] = [step for step in steps if step.get("name") == name]
                self.assertIn(step.get("continue-on-error"), (None, False))
                self.assertNotIn("|| true", step["run"])
                if name == required_ci.DESKTOP_SIGNIN_STEP:
                    self.assertIn("scripts/desktop_signin_release_check.py", step["run"])
                    self.assertIn('--version "$RAGON_VERSION"', step["run"])
                if name == required_ci.FIRST_SIGNIN_STEP:
                    # Tracker #6889: both ways the app offers, on each of its systems.
                    system = platform.split()[0].lower()
                    self.assertIn(
                        f"for row in desktop-password-{system} desktop-company-{system}; do\n"
                        '  python scripts/desktop_first_signin_check.py "$row"',
                        step["run"],
                    )
        for platform in ("Linux app", "Windows app", "Mac app"):
            self.assertIn((platform, required_ci.FIRST_SIGNIN_STEP), rows)

    def test_candidate_requires_planned_jobs_and_allows_staging_alternatives(self) -> None:
        inputs = release_defaults()
        inputs.update({"build_clients": True, "build_ide_extension": True})
        expected = required_ci.release_build_jobs(
            inputs, mac_engine_staged="false", windows_runner_configured=True
        )
        self.assertIn("build / windows / Node engine - windows-gfx1151", expected)
        for part in ("Forge", "Voice", "Programs", "Archive"):
            self.assertIn(f"build / windows / Sidecar archive / {part}", expected)
        self.assertIn("build / mac-engine / Mac engine (Apple silicon)", expected)
        self.assertIn("build / mac-engine / Mac engine (signing)", expected)
        self.assertIn("build / mac-engine / Mac engine (shipped file)", expected)
        self.assertIn("build / mac-engine / Image-search daemon (packed runtime)", expected)
        self.assertIn("build / desktop-mac / Mac preview - arm64", expected)
        self.assertIn("build / ide-extension / vsix", expected)
        self.assertIn("build / messengers-e2e / messengers-e2e", expected)
        self.assertIn("build / web-account-e2e / account-page", expected)
        self.assertIn("build / matrix-bridge / provisioned-homeserver", expected)
        self.assertIn("build / desktop-remote-awake / Keep-awake (macos-15)", expected)
        self.assertIn("build / desktop-remote-awake / Keep-awake (windows-2025)", expected)
        self.assertNotIn("build / ide-extension / open-vsx", expected)
        locales = workflow("release-build.yml")["jobs"]["release-note-row"]["strategy"]["matrix"][
            "locale"
        ]
        self.assertEqual(
            {name for name in expected if name.startswith("build / release-note-row (")},
            {f"build / release-note-row ({locale})" for locale in locales},
        )
        self.assertEqual(
            {name for name in expected if name.startswith("build / ragon-clients / Homebrew")},
            {
                f"build / ragon-clients / Homebrew install - {processor}-apple-darwin"
                for processor in ("aarch64", "x86_64")
            },
        )
        inputs.update({"client_targets": '["x86_64-unknown-linux-gnu"]', "dmg_arches": "[]"})
        staged = required_ci.release_build_jobs(
            inputs, mac_engine_staged="true", windows_runner_configured=False
        )
        self.assertIn("build / mac-engine / Mac engine (staged or built)", staged)
        self.assertNotIn("build / mac-engine / Mac engine (Apple silicon)", staged)
        self.assertNotIn("build / mac-engine / Mac engine (signing)", staged)
        self.assertNotIn("build / mac-engine / Mac engine (shipped file)", staged)
        self.assertNotIn("build / mac-engine / Image-search daemon (packed runtime)", staged)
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
        self.assertNotIn("needs.suites.result == 'skipped'", release["release"]["if"])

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

    def test_no_switch_lets_a_release_go_on_without_a_mac_job(self) -> None:
        """0.9.12 had one for its Intel Mac app; a variable left set from then must do nothing."""
        inputs = release_defaults()
        inputs.update({"skip_release_notes": True, "build_clients": True, "build_windows": True})
        planned = required_ci.release_build_jobs(
            inputs, mac_engine_staged="", windows_runner_configured=False
        )
        for red in (
            "build / desktop-mac / Mac preview - x64",
            "build / desktop-mac / Mac preview - arm64",
            "build / ragon-clients / x86_64-apple-darwin",
        ):
            with self.subTest(red=red):
                self.assertIn(red, planned)
                records = [
                    {**job(name), "conclusion": "failure"} if name == red else job(name)
                    for name in planned
                ]
                result, _, errors = replay_release(records, inputs, {"WITHOUT_INTEL_APP": "true"})
                self.assertEqual(result, 1, errors)
        preview = workflow("mac-preview.yml")["jobs"]["build"]
        self.assertNotIn("continue-on-error", preview)

    def test_the_candidate_plans_no_desktop_app_for_windows_on_arm(self) -> None:
        """It is left out of 0.9.12; no other job and no other version changes."""
        candidate = workflow("release-candidate.yml")
        given = candidate["jobs"]["build"]["with"]
        plans = {}
        for version in ("0.9.12", "0.9.13", ""):
            inputs = release_defaults() | {
                name: value for name, value in given.items() if "${{" not in str(value)
            }
            inputs["version"] = version
            plans[version] = required_ci.release_build_jobs(
                inputs, mac_engine_staged="", windows_runner_configured=False
            )
        arm = "build / windows / Desktop app - aarch64-pc-windows-msvc"
        self.assertEqual(set(plans["0.9.13"]) - set(plans["0.9.12"]), {arm})
        self.assertEqual(plans["0.9.13"], plans[""])
        self.assertIn(arm.replace("aarch64", "x86_64"), plans["0.9.12"])
        # windows.yml builds what the plan asks for: one list for 0.9.12 and one for the rest.
        matrix = workflow("windows.yml")["jobs"]["desktop"]["strategy"]["matrix"]["include"]
        self.assertTrue(matrix.startswith("${{ fromJSON(inputs.version == '0.9.12' && '["), matrix)
        only, rest = (json.loads(part) for part in re.findall(r"'(\[.*?\])'", matrix))
        self.assertEqual([row["target"] for row in only], ["x86_64-pc-windows-msvc"])
        self.assertEqual([row["target"] for row in rest], list(required_ci.WINDOWS_TARGETS))
        self.assertIn(only[0], rest)

    def test_two_runs_of_one_candidate_commit_do_not_wait_for_each_other(self) -> None:
        """A group by commit would hold the second run back until the first has ended."""
        candidate = workflow("release-candidate.yml")
        group = candidate["concurrency"]["group"]
        self.assertIn("${{ github.run_id }}", group)
        self.assertNotIn("github.sha", group)
        # Only the draft is made one after the other: one commit has one.
        stage = candidate["jobs"]["stage"]["concurrency"]
        self.assertTrue(stage["group"].endswith("-${{ github.sha }}"), stage)
        self.assertNotEqual(stage["group"], group)
        self.assertIs(stage["cancel-in-progress"], False)

    def test_release_build_plans_the_packaged_stop_and_revert_jobs(self) -> None:
        """Tracker #1321: the job inventory lists both jobs under the names the workflow gives them."""
        hosted = workflow("release-build.yml")["jobs"]
        mac = f"build / {hosted['desktop-stop-revert-mac']['name']}"
        windows = f"build / {hosted['desktop-stop-revert-windows']['name']}"
        for preview, clients, build_windows in product((True, False), repeat=3):
            inputs = release_defaults()
            inputs.update(
                {
                    "build_mac_preview": preview,
                    "build_clients": clients,
                    "build_windows": build_windows,
                }
            )
            planned = required_ci.release_build_jobs(
                inputs, mac_engine_staged="", windows_runner_configured=False
            )
            with self.subTest(preview=preview, clients=clients, windows=build_windows):
                self.assertEqual(mac in planned, preview and clients)
                self.assertEqual(windows in planned, build_windows)

    def test_release_build_refuses_a_green_test_job_when_tests_were_disabled(self) -> None:
        inputs = release_defaults()
        inputs["run_tests"] = False
        env = {
            "BUILD_INPUTS": json.dumps(inputs),
            "MAC_ENGINE_STAGED": "",
            "WINDOWS_RUNNER_CONFIGURED": "false",
            "GITHUB_REPOSITORY": "example/project",
            "GITHUB_SHA": HEAD,
            "GITHUB_RUN_ID": "42",
            "GITHUB_RUN_ATTEMPT": "2",
        }
        errors = StringIO()
        with (
            patch.object(sys, "argv", ["required_ci_jobs.py", "release-build"]),
            patch.dict("os.environ", env, clear=True),
            patch.object(
                required_ci,
                "api_json",
                return_value=[{"total_count": 1, "jobs": [job("build / test")]}],
            ) as api,
            redirect_stderr(errors),
        ):
            self.assertEqual(required_ci.main(), 1)
        api.assert_not_called()
        self.assertIn("release builds require run_tests=true", errors.getvalue())

    def test_release_dispatch_runs_the_guard_for_full_releases_and_candidates(self) -> None:
        release = workflow("release.yml")
        steps = release["jobs"]["validate"]["steps"]
        step = next(s for s in steps if s.get("name") == "Require release CI jobs")
        self.assertNotIn("if", step)
        inputs = release[True]["workflow_dispatch"]["inputs"]
        self.assertIs(inputs["build_clients"]["default"], True)
        core = ("RUN_TESTS", "BUILD_RAGON", "BUILD_DESKTOP")
        platforms = ("BUILD_CLIENTS", "BUILD_MAC_PREVIEW", "BUILD_DESK", "BUILD_WINDOWS")
        enabled = dict.fromkeys((*core, *platforms), "true")
        runner = {"RAGON_RUNNER": inputs["ragon_runner"]["default"]}
        for version, candidate, required in (
            ("0.9.12", "false", core),
            ("0.9.12", "true", (*core, *platforms)),
            ("0.9.12-rc.3", "true", (*core, *platforms)),
            ("0.9.12-beta.2", "true", (*core, *platforms[:-1])),
        ):
            for disabled in ("", *enabled):
                with self.subTest(version=version, candidate=candidate, disabled=disabled):
                    env = {**enabled, **runner, "CANDIDATE": candidate, "VERSION": version}
                    env.update(dict.fromkeys(filter(None, [disabled]), "false"))
                    result = subprocess.run(
                        ["bash", "-c", step["run"]], env=env, capture_output=True, check=False
                    )
                    self.assertEqual(result.returncode, int(disabled in required))


class TestBuildHostSteps(unittest.TestCase):
    """Replay the reports of landings that are tested on build hosts, where no hosted run exists."""

    PLAN: Final = {
        "python": ["tests/test_a.py"],
        "node": {"ide/vscode": ["src/a.ts"]},
        "crates": ["ragon-chat"],
        "alone": [],
    }
    NAMES: Final = ("python", "rust", "ide/vscode-types", "ide/vscode-package", "ide/vscode")

    def check(self, steps: list[tuple[str, str]], **changed: object) -> tuple[int, str]:
        """Run the program as a landing does, with the report on its standard input."""
        report = {
            "head": HEAD,
            "plan": self.PLAN,
            "steps": [{"name": name, "conclusion": conclusion} for name, conclusion in steps],
            **changed,
        }
        script = Path(required_ci.__file__)
        result = subprocess.run(
            [sys.executable, str(script), "build-hosts", "--head", HEAD],
            input=json.dumps(report),
            capture_output=True,
            text=True,
            check=False,
        )
        return result.returncode, result.stdout + result.stderr

    def test_every_planned_step_ran(self) -> None:
        # each host installs for itself, so that step may come twice
        green = [("install", "success"), ("install", "success")]
        green += [(name, "success") for name in self.NAMES]
        self.assertEqual(
            self.check(green), (0, f"All {len(self.NAMES)} required CI jobs passed on {HEAD}.\n")
        )
        green[2] = ("python", "known-red")
        self.assertEqual(self.check(green)[0], 0)

    def test_a_skipped_missing_red_or_doubled_step_refuses(self) -> None:
        for name in self.NAMES:
            others = [(other, "success") for other in self.NAMES if other != name]
            for steps, reason in (
                ([], "missing"),
                ([(name, "skipped")], "skipped"),
                ([(name, "failure")], "failure"),
                ([(name, "")], "no conclusion"),
                ([(name, "success")] * 2, "ambiguous step name"),
            ):
                with self.subTest(name=name, reason=reason):
                    code, said = self.check(others + steps)
                    self.assertEqual(code, 1)
                    self.assertIn(f"Required CI job failed: {name}: {reason}\n", said)

    def test_a_step_outside_the_plan_that_failed_refuses(self) -> None:
        steps = [(name, "success") for name in self.NAMES]
        self.assertEqual(self.check([*steps, ("install", "failure")])[0], 1)

    def test_a_report_that_proves_nothing_refuses(self) -> None:
        steps = [(name, "success") for name in self.NAMES]
        empty = {"python": [], "node": {}, "crates": [], "alone": []}
        for changed, reason in (
            ({"head": "b" * 40}, "different commit"),
            ({"plan": empty}, "no tests"),
            ({"plan": {**self.PLAN, "node": {"new/app": ["a.ts"]}}}, "new/app"),
            ({"plan": {}}, "could not be verified"),
        ):
            with self.subTest(reason=reason):
                code, said = self.check(steps, **changed)
                self.assertEqual(code, 1)
                self.assertIn(reason, said)


def git(repo: Path, *args: str) -> str:
    """Run Git in a fixture repository."""
    identity = ("-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid")
    command = ["git", "-C", str(repo), *identity, *args]
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout.strip()


def commit(repo: Path, *paths: str) -> str:
    """Commit a change of each path; return the commit."""
    for path in paths:
        if path == "ragon-engine":  # The pin: a submodule's commit, with nothing checked out.
            git(repo, "update-index", "--add", "--cacheinfo", f"160000,{'c' * 40},{path}")
            continue
        (repo / path).parent.mkdir(parents=True, exist_ok=True)
        with (repo / path).open("a", encoding="utf-8") as file:
            file.write("# changed\n")
        git(repo, "add", path)
    git(repo, "commit", "-qm", "fixture")
    return git(repo, "rev-parse", "HEAD")


def line(repo: Path) -> str:
    """Start the line that changes land on; return its first commit."""
    git(repo, "init", "-q", "-b", "line")
    (repo / "scripts").mkdir()
    shutil.copy(ROOT / SCRIPT, repo / SCRIPT)
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    return git(repo, "rev-parse", "HEAD")


def merge(repo: Path) -> None:
    """Check out what GitHub tests for a pull request: the merge of its branch into the line."""
    git(repo, "checkout", "-q", "line")
    git(repo, "merge", "-q", "--no-ff", "-m", "merge", "request")


def pull_request(repo: Path, *changed: str) -> str:
    """Check out GitHub's merge of a pull request that changes these paths; return the request's head."""
    line(repo)
    git(repo, "checkout", "-qb", "request")
    head = commit(repo, *changed)
    git(repo, "checkout", "-q", "line")
    # The line moved on in a watched file: not this request's change.
    commit(repo, ".github/engine-hand-runs/line.json")
    merge(repo)
    return head


def merge_group(repo: Path, *commits: str) -> tuple[str, str]:
    """Check out a merge group with one commit for each path; return its base and its head."""
    base = line(repo)
    for path in commits:
        commit(repo, path)
    return base, git(repo, "rev-parse", "HEAD")


def landing(repo: Path, event: str, *changed: str) -> tuple[str, str]:
    """Check out a pull request or a merge group that changes these paths; return base and head."""
    if event == "merge_group":
        return merge_group(repo, *changed)
    return "", pull_request(repo, *changed)


def hosted_jobs(repo: Path, name: str, event: str, base: str, head: str, **ends: str) -> list[dict]:
    """List what GitHub shows for an engine workflow: its own `select` step decides which jobs run.

    A job that runs ends as `ends` says for its key, green by default.
    """
    jobs = workflow(name)["jobs"]
    [step] = [step for step in jobs["select"]["steps"] if step.get("id") == "paths"]
    output = repo.parent / f"{repo.name}-{name}-output"
    output.unlink(missing_ok=True)
    env = {
        **os.environ,
        "GITHUB_EVENT_NAME": event,
        "BASE_SHA": base,
        "HEAD_SHA": head,
        "GITHUB_OUTPUT": str(output),
    }
    subprocess.run(["bash", "-eo", "pipefail", "-c", step["run"]], cwd=repo, env=env, check=True)
    chosen = output.read_text(encoding="utf-8")
    assert chosen in ("run=true\n", "run=false\n")
    listed = [job("select")]
    for key, config in jobs.items():
        if key == "select":
            continue
        assert (config["needs"], "needs.select.outputs.run != 'false'" in config["if"]) == (
            "select",
            True,
        )
        end = ends.get(key.replace("-", "_"), "success") if chosen == "run=true\n" else "skipped"
        listed.append(ended(config.get("name", key), end))
    return listed


def both_engine_workflows(
    repo: Path, event: str, base: str, head: str, **ends: str
) -> dict[str, list[dict]]:
    """List what GitHub shows for both engine workflows."""
    return {name: hosted_jobs(repo, name, event, base, head, **ends) for name in (CTEST, CHAT)}


Hosted = dict[str, list[dict] | None]
# The pull requests GitHub lists with each run of one event, the title of those runs, and their jobs.
Started = tuple[list[int], str | None, Hosted]


def replay_engine(
    head: str,
    hosted: Hosted | list[Started],
    event: str = "pull_request",
    judged: dict[str, set[str]] | None = None,
    base: str = "",
    wait: int = 0,
) -> tuple[int, str]:
    """Run the landing check with these jobs for the named workflows (None: no run); all others are green.

    The landing is the checked-out merge. `judged` receives what the check read of each workflow: its
    "runs", its "jobs" or both. A list stands for several events on the same commit, the newest last.
    """
    merge_sha = head if event == "merge_group" else git(Path.cwd(), "rev-parse", "HEAD")
    names = list(required_ci.LANDING_JOBS)
    read = {} if judged is None else judged
    started = hosted if isinstance(hosted, list) else [([REQUEST], title(event, merge_sha), hosted)]

    def api(endpoint: str, *, paginate: bool = False) -> list:
        assert paginate
        parts = endpoint.split("/")
        if parts[4] == "workflows":
            workflow_name = parts[5]
            read.setdefault(workflow_name, set()).add("runs")
            runs = []
            for order, (requests, shown, of_run) in enumerate(started):
                jobs = of_run.get(workflow_name, [])
                if jobs is None or (order and workflow_name not in of_run):
                    continue
                bad = [
                    j["conclusion"] for j in jobs if j["conclusion"] not in ("success", "skipped")
                ]
                run = {
                    "id": names.index(workflow_name) + 100 * order,
                    "head_sha": head,
                    "path": f".github/workflows/{workflow_name}",
                    "event": event,
                    "status": "completed",
                    "conclusion": bad[0] if bad else "success",
                    "run_attempt": 1,
                    "pull_requests": [{"number": number} for number in requests],
                    "display_title": shown,
                }
                runs.append(run)
            return [{"total_count": len(runs), "workflow_runs": runs}]
        number = int(parts[5])
        name = names[number % 100]
        read[name].add("jobs")
        jobs = started[number // 100][2].get(name) or [
            job(required) for required in required_ci.LANDING_JOBS[name]
        ]
        jobs = [{**j, "head_sha": head, "run_id": number, "run_attempt": 1} for j in jobs]
        return [{"total_count": len(jobs), "jobs": jobs}]

    errors = StringIO()
    argv = [*LANDING_ARGS[:-1], head, "--event", event, "--base", base]
    argv += ["--merge", merge_sha, *numbered(event)]
    with (
        patch.object(sys, "argv", [*argv, "--wait-seconds", str(wait)]),
        patch.object(required_ci, "api_json", side_effect=api),
        redirect_stdout(StringIO()),
        redirect_stderr(errors),
    ):
        return required_ci.main(), errors.getvalue()


def ended(name: str, conclusion: str) -> dict:
    """A job with this conclusion, as GitHub lists it: a skipped one never had a runner."""
    return {
        **job(name),
        "conclusion": conclusion,
        "runner_id": None if conclusion == "skipped" else 7,
    }


# What GitHub shows for a change that neither workflow watches.
UNTOUCHED: Final[Hosted] = {
    CTEST: [job("select"), ended("engine-ctest", "skipped")],
    CHAT: [job("select"), ended(SERVER_BUILD, "skipped"), ended(HAND_RUN, "skipped")],
}
EVENTS: Final = ("pull_request", "merge_group")
ENGINE_JOBS: Final = [
    (name, required) for name in (CTEST, CHAT) for required in required_ci.LANDING_JOBS[name]
]


@pytest.mark.parametrize("event", EVENTS)
def test_a_landing_that_leaves_the_engine_alone_needs_no_engine_job(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, event: str
) -> None:
    base, head = landing(tmp_path, event, "docs/example.md", "scripts/engine_hand_run.py.md")
    monkeypatch.chdir(tmp_path)
    # Neither job would pass, and neither starts.
    hosted = both_engine_workflows(
        tmp_path, event, base, head, engine_ctest="failure", server_build="failure"
    )
    assert hosted == UNTOUCHED
    judged: dict[str, set[str]] = {}
    assert replay_engine(head, hosted, event, judged, base) == (0, "")
    assert (judged.get(CTEST), judged.get(CHAT)) == ({"runs", "jobs"}, {"runs", "jobs"})


@pytest.mark.parametrize("event", EVENTS)
def test_a_landing_that_moves_the_engine_passes_with_both_workflows_green(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, event: str
) -> None:
    # The pin is not in the group's last commit.
    base, head = landing(tmp_path, event, "ragon-engine", "docs/example.md")
    monkeypatch.chdir(tmp_path)
    hosted = both_engine_workflows(tmp_path, event, base, head)
    assert {j["conclusion"] for jobs in hosted.values() for j in jobs} == {"success"}
    judged: dict[str, set[str]] = {}
    assert replay_engine(head, hosted, event, judged, base) == (0, "")
    assert (judged.get(CTEST), judged.get(CHAT)) == ({"runs", "jobs"}, {"runs", "jobs"})


@pytest.mark.parametrize("event", EVENTS)
@pytest.mark.parametrize("touched", [True, False])
@pytest.mark.parametrize("engine_job", ENGINE_JOBS)
@pytest.mark.parametrize("end", ["success", "skipped", "failure", "cancelled", "missing"])
def test_each_result_of_each_engine_job(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    event: str,
    touched: bool,
    engine_job: tuple[str, str],
    end: str,
) -> None:
    """A green job always passes. A skipped one passes only beside `select`, for an untouched engine."""
    name, required = engine_job
    base, head = landing(tmp_path, event, "ragon-engine" if touched else "docs/example.md", "a.md")
    monkeypatch.chdir(tmp_path)
    others = [job(other) for other in required_ci.LANDING_JOBS[name] if other != required]
    hosted: Hosted = {name: others + ([] if end == "missing" else [ended(required, end)])}
    code, errors = replay_engine(head, hosted, event, base=base)
    passes = end == "success" or (end == "skipped" and not touched and required != "select")
    assert code == int(not passes), errors
    assert passes or f"{name}: " in errors


@pytest.mark.parametrize(
    ("hosted", "message"),
    [
        *(
            ({CTEST: [job("select"), ended("engine-ctest", end)]}, f"{CTEST}: workflow concluded")
            for end in ("failure", "cancelled")
        ),
        *(
            (
                {CHAT: [job("select"), job(SERVER_BUILD), ended(HAND_RUN, end)]},
                f"{CHAT}: workflow concluded",
            )
            for end in ("failure", "cancelled")
        ),
        ({CTEST: None}, f"missing or incomplete: {CTEST}"),
        ({CHAT: None}, f"missing or incomplete: {CHAT}"),
        ({CTEST: [job("select")]}, "engine-ctest: missing"),
        ({CHAT: [job("select"), job(SERVER_BUILD)]}, f"{HAND_RUN}: missing"),
        ({CTEST: [ended("engine-ctest", "skipped")]}, "select: missing"),
        (
            {CTEST: [ended("select", "skipped"), ended("engine-ctest", "skipped")]},
            "select: completed / skipped",
        ),
        (
            {CHAT: [job("select"), job(SERVER_BUILD), ended(HAND_RUN, "skipped")]},
            f"{HAND_RUN}: completed / skipped",
        ),
        # A green selection does not excuse the skip when the check itself sees the engine change.
        ({CTEST: UNTOUCHED[CTEST]}, "engine-ctest: completed / skipped"),
        ({CHAT: UNTOUCHED[CHAT]}, f"{SERVER_BUILD}: completed / skipped"),
    ],
)
def test_a_landing_that_moves_the_engine_is_stopped_by_a_red_or_missing_job(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, hosted: Hosted, message: str
) -> None:
    head = pull_request(tmp_path, "ragon-engine", "docs/example.md")
    monkeypatch.chdir(tmp_path)
    code, errors = replay_engine(head, hosted)
    assert code == 1
    assert message in errors


@pytest.mark.parametrize("event", EVENTS)
@pytest.mark.parametrize(
    ("name", "pattern"),
    [(name, path) for name in (CTEST, CHAT) for path in required_ci.ENGINE_PATHS[name]],
)
def test_every_path_an_engine_workflow_tests_makes_its_jobs_required(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, event: str, name: str, pattern: str
) -> None:
    changed = pattern.replace("**", "deeper/new.json")
    base, head = landing(tmp_path, event, changed, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    assert [j["conclusion"] for j in hosted_jobs(tmp_path, name, event, base, head)] == [
        "success"
    ] * len(required_ci.LANDING_JOBS[name])
    code, errors = replay_engine(head, {name: UNTOUCHED[name]}, event, base=base)
    assert (code, f"{name}: " in errors and "completed / skipped" in errors) == (1, True)


def test_the_push_filter_of_the_chat_workflow_is_the_scripts_list() -> None:
    assert tuple(workflow(CHAT)[True]["push"]["paths"]) == required_ci.ENGINE_PATHS[CHAT]


def test_an_engine_run_that_exists_counts_even_when_nothing_asked_for_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    head = pull_request(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    red = {**UNTOUCHED, CHAT: [job("select"), job(SERVER_BUILD), ended(HAND_RUN, "failure")]}
    code, errors = replay_engine(head, red)
    assert (code, f"{CHAT}: workflow concluded failure" in errors) == (1, True)


@pytest.mark.parametrize("event", EVENTS)
@pytest.mark.parametrize("missing", [CTEST, CHAT, WORKFLOW])
def test_a_missing_run_is_never_excused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, missing: str, event: str
) -> None:
    base, head = landing(tmp_path, event, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    code, errors = replay_engine(head, {**UNTOUCHED, missing: None}, event, base=base)
    assert (code, f"missing or incomplete: {missing}" in errors) == (1, True)


@pytest.mark.parametrize("event", EVENTS)
def test_a_change_that_cannot_be_read_counts_as_one_of_the_engine(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, event: str
) -> None:
    base, head = landing(tmp_path, event, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    assert replay_engine(head, UNTOUCHED, event, base=base) == (0, "")
    unreadable = [("b" * 40, base)]  # The checkout is not this landing.
    if event == "merge_group":
        unreadable += [(head, "b" * 40), (head, "")]  # The base is not there, or was not named.
    for judged_head, judged_base in unreadable:
        hosted = both_engine_workflows(tmp_path, event, judged_base, judged_head)
        assert {j["conclusion"] for jobs in hosted.values() for j in jobs} == {"success"}
        code, errors = replay_engine(judged_head, UNTOUCHED, event, base=judged_base)
        assert (code, errors.count("completed / skipped")) == (1, 3)


def test_a_file_the_line_moved_among_the_watched_ones_needs_the_engine_jobs(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The request edits a document, and its merge changes a file of the chat workflow."""
    line(tmp_path)
    document = tmp_path / "docs/sample.txt"
    document.parent.mkdir()
    document.write_text("shared\n" * 20, encoding="utf-8")
    git(tmp_path, "add", ".")
    git(tmp_path, "commit", "-qm", "document")
    git(tmp_path, "checkout", "-qb", "request")
    head = commit(tmp_path, "docs/sample.txt")
    git(tmp_path, "checkout", "-q", "line")
    (tmp_path / "scripts/engine_hand_run_plugin").mkdir()
    git(tmp_path, "mv", "docs/sample.txt", "scripts/engine_hand_run_plugin/sample.txt")
    git(tmp_path, "commit", "-qm", "move")
    merge(tmp_path)
    monkeypatch.chdir(tmp_path)
    # What GitHub's own path filter would compare, and what lands.
    assert git(tmp_path, "diff", "--name-only", "HEAD^1...HEAD^2") == "docs/sample.txt"
    landed = git(tmp_path, "diff", "--name-only", "HEAD^1", "HEAD")
    assert landed == "scripts/engine_hand_run_plugin/sample.txt"
    green = both_engine_workflows(tmp_path, "pull_request", "", head)
    assert green[CHAT] == [job("select"), job(SERVER_BUILD), job(HAND_RUN)]
    assert replay_engine(head, green) == (0, "")
    red = both_engine_workflows(tmp_path, "pull_request", "", head, server_build="failure")
    assert replay_engine(head, red)[0] == 1
    assert replay_engine(head, UNTOUCHED)[0] == 1


def test_a_change_the_line_already_has_needs_no_engine_job(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The request and the line made the same edit, so the merge lands nothing of the engine."""
    line(tmp_path)
    git(tmp_path, "checkout", "-qb", "request")
    commit(tmp_path, "scripts/engine_hand_run.py")
    head = commit(tmp_path, "docs/example.md")
    git(tmp_path, "checkout", "-q", "line")
    commit(tmp_path, "docs/line.md")  # Without it both edits could be one and the same commit.
    commit(tmp_path, "scripts/engine_hand_run.py")
    merge(tmp_path)
    monkeypatch.chdir(tmp_path)
    assert "engine_hand_run.py" in git(tmp_path, "diff", "--name-only", "HEAD^1...HEAD^2")
    assert git(tmp_path, "diff", "--name-only", "HEAD^1", "HEAD") == "docs/example.md"
    hosted = both_engine_workflows(tmp_path, "pull_request", "", head, server_build="failure")
    assert hosted == UNTOUCHED
    assert replay_engine(head, hosted) == (0, "")


# A run of every required workflow, each job green.
OTHERS_GREEN: Final[Hosted] = {name: [] for name in required_ci.LANDING_JOBS}
# Titles that are not the landing's own, for a landing with the given merge.
FOREIGN_TITLES: Final = {
    "none": lambda _merge: None,
    "empty": lambda _merge: "",
    "the pull request's title": lambda _merge: "ci: a landing needs the engine's jobs",
    "another pull request": lambda merge: title("pull_request", merge, 8),
    "a longer number": lambda merge: title("pull_request", merge, 77),
    "another merge": lambda _merge: title("pull_request", "e" * 40),
    "a merge group": lambda merge: title("merge_group", merge),
    "more before it": lambda merge: "Revert " + title("pull_request", merge),
    "more after it": lambda merge: title("pull_request", merge) + " again",
    "a part of it": lambda merge: title("pull_request", merge)[:-1],
    "the merge alone": lambda merge: merge,
    "other letters": lambda merge: title("pull_request", merge).upper(),
}


@pytest.mark.parametrize("listed", [[], [REQUEST], [8], [REQUEST, 8]])
@pytest.mark.parametrize("name", [CTEST, CHAT, WORKFLOW, SECOND_WORKFLOW, COVERAGE_WORKFLOW])
@pytest.mark.parametrize("foreign", FOREIGN_TITLES)
def test_a_run_with_another_title_never_counts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, foreign: str, name: str, listed: list[int]
) -> None:
    """Neither green nor red, older or newer, whatever pull requests GitHub lists with it."""
    head = pull_request(tmp_path, "ragon-engine")
    monkeypatch.chdir(tmp_path)
    merge_sha = git(tmp_path, "rev-parse", "HEAD")
    own = title("pull_request", merge_sha)
    shown = FOREIGN_TITLES[foreign](merge_sha)
    names = required_ci.LANDING_JOBS[name]
    green: Hosted = {name: [job(required) for required in names]}
    red: Hosted = {name: [ended(required, "failure") for required in names]}
    # Its own run is missing, and the other one is green.
    code, errors = replay_engine(head, [([REQUEST], own, {name: None}), (listed, shown, green)])
    assert (code, f"missing or incomplete: {name}" in errors) == (1, True)
    # Its own run decides beside a newer one, and also beside an older one.
    assert replay_engine(head, [([], own, green), (listed, shown, red)]) == (0, "")
    code, errors = replay_engine(head, [([], own, red), (listed, shown, green)])
    assert (code, f"{name}: workflow concluded failure" in errors) == (1, True)
    assert replay_engine(head, [(listed, shown, red), ([], own, OTHERS_GREEN)]) == (0, "")


@pytest.mark.parametrize(("first", "last"), [("failure", "success"), ("success", "failure")])
def test_the_newest_run_of_the_same_merge_counts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, first: str, last: str
) -> None:
    """As after closing the pull request and opening it again."""
    head = pull_request(tmp_path, "ragon-engine")
    monkeypatch.chdir(tmp_path)
    own = title("pull_request", git(tmp_path, "rev-parse", "HEAD"))
    runs: list[Started] = [
        ([REQUEST], own, {CTEST: [job("select"), ended("engine-ctest", end)]})
        for end in (first, last)
    ]
    assert replay_engine(head, runs)[0] == int(last != "success")


def test_a_red_run_of_another_request_does_not_stop_a_landing_that_needs_no_engine_job(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    head = pull_request(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    own = both_engine_workflows(tmp_path, "pull_request", "", head)
    assert own == UNTOUCHED
    merge_sha = git(tmp_path, "rev-parse", "HEAD")
    red: Hosted = {CTEST: [job("select"), ended("engine-ctest", "failure")]}
    runs: list[Started] = [
        ([], title("pull_request", "e" * 40, 8), red),
        (
            [],
            title("pull_request", merge_sha),
            {**OTHERS_GREEN, **own},
        ),
        ([], title("pull_request", "e" * 40, 8), red),
    ]
    assert replay_engine(head, runs) == (0, "")


def test_a_run_of_an_earlier_merge_proves_nothing_about_another_engine_pin(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The request stays as it is, and its base moves to another engine: same number, same commit."""

    def pin(revision: str) -> str:
        entry = f"160000,{revision * 40},ragon-engine"
        git(tmp_path, "update-index", "--add", "--cacheinfo", entry)
        git(tmp_path, "commit", "-qm", "pin")
        return git(tmp_path, "rev-parse", "HEAD")

    line(tmp_path)
    old_base = pin("1")
    git(tmp_path, "checkout", "-qb", "request")
    head = commit(tmp_path, SCRIPT)
    merge(tmp_path)
    monkeypatch.chdir(tmp_path)
    old_merge = git(tmp_path, "rev-parse", "HEAD")
    old = both_engine_workflows(tmp_path, "pull_request", "", head)
    assert replay_engine(head, old) == (0, "")
    git(tmp_path, "checkout", "-q", "-B", "line", old_base)
    pin("2")
    merge(tmp_path)
    new_merge = git(tmp_path, "rev-parse", "HEAD")
    assert git(tmp_path, "rev-parse", "HEAD^2") == head
    assert git(tmp_path, "diff", "--name-only", old_merge, new_merge) == "ragon-engine"
    earlier: Started = ([REQUEST], title("pull_request", old_merge), old)
    current = title("pull_request", new_merge)
    # Only the engine runs are missing for the new merge.
    waiting: Started = ([REQUEST], current, {**OTHERS_GREEN, CTEST: None, CHAT: None})
    code, errors = replay_engine(head, [earlier, waiting])
    assert (code, f"missing or incomplete: {CTEST}, {CHAT}" in errors) == (1, True)
    assert current in errors
    assert "push a commit, or close and reopen the pull request" in errors
    # They came, and the server does not build with the new pin.
    red = both_engine_workflows(tmp_path, "pull_request", "", head, server_build="failure")
    code, errors = replay_engine(head, [earlier, ([REQUEST], current, {**OTHERS_GREEN, **red})])
    assert (code, f"{CHAT}: workflow concluded failure" in errors) == (1, True)
    # An older merge that was red does not stop this one either.
    green = both_engine_workflows(tmp_path, "pull_request", "", head)
    stale: Started = (*earlier[:2], red)
    assert replay_engine(head, [stale, ([REQUEST], current, {**OTHERS_GREEN, **green})]) == (0, "")


def test_one_commit_in_two_pull_requests_is_judged_for_each_base(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The other request's base has the new pin already, so its jobs were rightly skipped, not these."""
    line(tmp_path)
    git(tmp_path, "checkout", "-qb", "other-line")
    commit(tmp_path, "ragon-engine")
    git(tmp_path, "checkout", "-qb", "request")
    head = commit(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    git(tmp_path, "checkout", "-q", "other-line")
    git(tmp_path, "merge", "-q", "--no-ff", "-m", "merge", "request")
    other = both_engine_workflows(tmp_path, "pull_request", "", head)
    assert other == UNTOUCHED
    assert replay_engine(head, other) == (0, "")
    others = title("pull_request", git(tmp_path, "rev-parse", "HEAD"), 8)
    merge(tmp_path)
    mine = title("pull_request", git(tmp_path, "rev-parse", "HEAD"))
    own = both_engine_workflows(tmp_path, "pull_request", "", head, engine_ctest="failure")
    for listed, other_listed in (([REQUEST], [8]), ([REQUEST, 8], [REQUEST, 8]), ([], [])):
        code, errors = replay_engine(head, [(listed, mine, own), (other_listed, others, other)])
        assert (code, f"{CTEST}: workflow concluded failure" in errors) == (1, True)
    # Even under this request's title, skipped jobs prove nothing here.
    assert replay_engine(head, other)[0] == 1


def rendered(expression: str, github: dict) -> str:
    """Fill in a `run-name` as GitHub does: context values, and `||` for a value that is not there."""

    def value(term: str) -> object:
        if term.startswith("'"):
            return term.strip("'")
        found: object = {"github": github}
        for part in term.split("."):
            found = found.get(part) if isinstance(found, dict) else None
        return found

    def fill(match: re.Match[str]) -> str:
        return str(next((v for term in match[1].split("||") if (v := value(term.strip()))), ""))

    return re.sub(r"\$\{\{(.*?)\}\}", fill, expression)


@pytest.mark.parametrize("name", list(required_ci.LANDING_JOBS))
def test_each_required_workflow_names_its_runs_as_the_landing_check_expects(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, name: str
) -> None:
    expression = workflow(name).get("run-name", "")
    request = {"number": REQUEST, "title": "a title of its own", "head": {"sha": HEAD}}
    pull = {"event_name": "pull_request", "sha": MERGE, "event": {"pull_request": request}}
    group = {"event_name": "merge_group", "sha": HEAD, "event": {"merge_group": {}}}
    assert rendered(expression, pull) == title("pull_request", MERGE)
    assert rendered(expression, group) == title("merge_group", HEAD)
    # Other starts have a title too, and it is never that of a landing.
    push = {"event_name": "push", "sha": HEAD, "event": {}}
    assert rendered(expression, push) == f"push none {HEAD}"
    # The check accepts exactly what the workflow makes.
    head = pull_request(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    shown = rendered(expression, {**pull, "sha": git(tmp_path, "rev-parse", "HEAD")})
    assert replay_engine(head, [([], shown, UNTOUCHED)]) == (0, "")


def test_a_docs_only_group_never_waits_for_a_server_build(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    base, head = merge_group(tmp_path, "docs/one.md", "docs/two.md")
    monkeypatch.chdir(tmp_path)
    clock = [0.0]

    def pause(seconds: float) -> None:
        clock[0] += seconds

    timer = SimpleNamespace(monotonic=lambda: clock[0], sleep=pause)
    monkeypatch.setattr(required_ci, "time", timer)
    hosted = both_engine_workflows(tmp_path, "merge_group", base, head, server_build="failure")
    assert replay_engine(head, hosted, "merge_group", base=base, wait=4200) == (0, "")
    assert clock[0] == 0
    # A run that never came is a fault of the group, whatever it changes.
    code, errors = replay_engine(head, {CHAT: None}, "merge_group", base=base, wait=4200)
    assert (code, f"missing or incomplete: {CHAT}" in errors, clock[0]) == (1, True, 4200)


@pytest.mark.parametrize("arguments", [["pull_request"], ["merge_group", "--pull-request", "7"]])
def test_only_a_pull_request_has_a_number_and_it_must_be_named(
    arguments: list[str], capsys: pytest.CaptureFixture[str]
) -> None:
    with patch.object(sys, "argv", [*LANDING_ARGS, "--merge", MERGE, "--event", *arguments]):
        assert required_ci.main() == 1
    assert "needs its number" in capsys.readouterr().err


def test_the_tested_merge_must_be_a_full_commit(capsys: pytest.CaptureFixture[str]) -> None:
    with patch.object(sys, "argv", [*LANDING_ARGS, "--merge", MERGE[:12]]):
        assert required_ci.main() == 1
    assert "full commit SHA of the tested merge" in capsys.readouterr().err


def test_a_hosted_job_runs_clippy_on_the_watchdog_crate():
    """Bug #2566: no hosted job linted ragon-rs/watchdog, so an x86_64 lint failure went unseen."""
    data = yaml.safe_load((ROOT / ".github/workflows/rust-lint.yml").read_text(encoding="utf-8"))
    found = [
        step
        for job in data["jobs"].values()
        for step in job.get("steps", [])
        if "clippy" in step.get("run", "") and "ragon-rs/watchdog" in step.get("run", "")
    ]
    assert found, "no clippy step in rust-lint.yml names ragon-rs/watchdog"
    assert "-D warnings" in found[0]["run"]


def test_a_landing_waits_for_every_lint_job():
    """Bug #2606: a landing did not ask for lint-watchdog, so a red or missing one went unseen."""
    jobs = workflow(WORKFLOW)["jobs"]
    crates = jobs["lint"]["strategy"]["matrix"]["crate"]
    others = [name for name in jobs if name not in ("lint", required_ci.SELECT)]
    expected = [*(f"lint ({crate})" for crate in crates), *others]
    assert list(required_ci.LANDING_JOBS[WORKFLOW]) == expected


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell")
@pytest.mark.parametrize("code", [0, 101])
def test_the_watchdog_lint_puts_the_launchers_manifest_back(tmp_path: Path, code: int):
    """Bug #2606: the launcher's manifest stayed moved aside, whether clippy was content or not."""
    steps = workflow(WORKFLOW)["jobs"]["lint-watchdog"]["steps"]
    [run] = [step["run"] for step in steps if "clippy" in step.get("run", "")]
    manifest = tmp_path / "ragon-rs" / "Cargo.toml"
    (tmp_path / "ragon-rs" / "watchdog").mkdir(parents=True)
    manifest.write_text("launcher")
    cargo = tmp_path / "bin" / "cargo"
    cargo.parent.mkdir()
    # The crate is linted from its own folder, with no launcher's manifest above it.
    cargo.write_text(
        f'#!/bin/sh\n[ ! -e ../Cargo.toml ] || exit 9\n[ "${{PWD##*/}}" = watchdog ] || exit 8\nexit {code}\n'
    )
    cargo.chmod(0o755)
    env = {"PATH": f"{cargo.parent}:/usr/bin:/bin"}
    done = subprocess.run(["bash", "-e", "-c", run], cwd=tmp_path, env=env, check=False)
    assert done.returncode == code
    assert manifest.read_text() == "launcher"
    assert not manifest.with_name("Cargo.toml.launcher").exists()
