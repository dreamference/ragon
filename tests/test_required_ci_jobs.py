"""Replay missing and skipped required jobs without contacting GitHub."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from itertools import product
from pathlib import Path
from typing import Final
from unittest.mock import patch

import pytest
import yaml

from scripts import required_ci_jobs as required_ci

WORKFLOWS: Final = Path(__file__).resolve().parents[1] / ".github" / "workflows"
HEAD: Final = "a" * 40
WORKFLOW: Final = "rust-lint.yml"
SECOND_WORKFLOW: Final = "search-service-conformance.yml"
COVERAGE_WORKFLOW: Final = "coverage-change.yml"
CTEST: Final = "engine-ctest.yml"
CHAT: Final = "engine-chat.yml"
SERVER_BUILD: Final = "Pinned server build and contract list (no GPU)"
HAND_RUN: Final = "Recorded GB10 run of the pinned server"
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


def replay_release(records: list[dict], inputs: dict) -> tuple[int, str, str]:
    """Run the release-build check on the given jobs and return its exit code and output."""
    env = {
        "BUILD_INPUTS": json.dumps(inputs),
        "MAC_ENGINE_STAGED": "",
        "WINDOWS_RUNNER_CONFIGURED": "false",
        "GITHUB_REPOSITORY": "example/project",
        "GITHUB_SHA": HEAD,
        "GITHUB_RUN_ID": "42",
        "GITHUB_RUN_ATTEMPT": "2",
    }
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
        patch.object(sys, "argv", [*LANDING_ARGS, "--event", event]),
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
        # The path filter is judged on the merge, its parents and the workflow files.
        checkout = gate["jobs"]["required-jobs"]["steps"][0]["with"]
        self.assertEqual(checkout["fetch-depth"], 2)
        self.assertEqual(
            checkout["sparse-checkout"].split(),
            ["/scripts/required_ci_jobs.py", "/.github/workflows/"],
        )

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
        self.assertIn("build / messengers-e2e / messengers-e2e", expected)
        self.assertIn("build / web-account-e2e / account-page", expected)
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
        self.assertIs(
            release[True]["workflow_dispatch"]["inputs"]["build_clients"]["default"], True
        )
        core = ("RUN_TESTS", "BUILD_RAGON", "BUILD_DESKTOP")
        platforms = ("BUILD_CLIENTS", "BUILD_MAC_PREVIEW", "BUILD_DESK", "BUILD_WINDOWS")
        enabled = dict.fromkeys((*core, *platforms), "true")
        for version, candidate, required in (
            ("0.9.12", "false", core),
            ("0.9.12", "true", (*core, *platforms)),
            ("0.9.12-rc.3", "true", (*core, *platforms)),
            ("0.9.12-beta.2", "true", (*core, *platforms[:-1])),
        ):
            for disabled in ("", *enabled):
                with self.subTest(version=version, candidate=candidate, disabled=disabled):
                    env = {**enabled, "CANDIDATE": candidate, "VERSION": version}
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


def pull_request(repo: Path, *changed: str) -> str:
    """Check out GitHub's merge of a pull request that changes these paths; return the request's head."""

    def git(*args: str) -> str:
        identity = ("-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid")
        command = ["git", "-C", str(repo), *identity, *args]
        return subprocess.run(command, check=True, capture_output=True, text=True).stdout.strip()

    def commit(*paths: str) -> None:
        for path in paths:
            if path == "ragon-engine":  # The pin: a submodule's commit, with nothing checked out.
                git("update-index", "--add", "--cacheinfo", f"160000,{'c' * 40},{path}")
                continue
            (repo / path).parent.mkdir(parents=True, exist_ok=True)
            with (repo / path).open("a", encoding="utf-8") as file:
                file.write("# changed\n")
            git("add", path)
        git("commit", "-qm", "fixture")

    git("init", "-q", "-b", "line")
    shutil.copytree(WORKFLOWS, repo / ".github/workflows")
    git("add", ".")
    git("commit", "-qm", "base")
    git("checkout", "-qb", "request")
    commit(*changed)
    head = git("rev-parse", "HEAD")
    git("checkout", "-q", "line")
    commit(
        ".github/engine-hand-runs/line.json"
    )  # The line moved on in a watched file: not this request's change.
    git("merge", "-q", "--no-ff", "-m", "merge", "request")
    return head


def replay_engine(
    head: str,
    hosted: dict[str, list[dict] | None],
    event: str = "pull_request",
    judged: dict[str, set[str]] | None = None,
) -> tuple[int, str]:
    """Run the landing check with these jobs for the named workflows (None: no run); all others are green.

    `judged` receives what the check read of each workflow: its "runs", its "jobs" or both.
    """
    names = list(required_ci.LANDING_JOBS)
    read = {} if judged is None else judged

    def api(endpoint: str, *, paginate: bool = False) -> list:
        assert paginate
        parts = endpoint.split("/")
        if parts[4] == "workflows":
            workflow_name = parts[5]
            read.setdefault(workflow_name, set()).add("runs")
            jobs = hosted.get(workflow_name, [])
            bad = [
                j["conclusion"] for j in jobs or [] if j["conclusion"] not in ("success", "skipped")
            ]
            run = {
                "id": names.index(workflow_name),
                "head_sha": head,
                "path": f".github/workflows/{workflow_name}",
                "event": event,
                "status": "completed",
                "conclusion": bad[0] if bad else "success",
                "run_attempt": 1,
            }
            runs = [] if jobs is None else [run]
            return [{"total_count": len(runs), "workflow_runs": runs}]
        number = int(parts[5])
        name = names[number]
        read[name].add("jobs")
        jobs = hosted.get(name) or [job(required) for required in required_ci.LANDING_JOBS[name]]
        jobs = [{**j, "head_sha": head, "run_id": number, "run_attempt": 1} for j in jobs]
        return [{"total_count": len(jobs), "jobs": jobs}]

    errors = StringIO()
    argv = [*LANDING_ARGS[:-1], head, "--event", event]
    with (
        patch.object(sys, "argv", argv),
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
UNTOUCHED: Final = {CTEST: [job("select"), ended("engine-ctest", "skipped")], CHAT: None}


def test_a_landing_that_leaves_the_engine_alone_needs_no_engine_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    head = pull_request(tmp_path, "docs/example.md", "scripts/engine_hand_run.py.md")
    monkeypatch.chdir(tmp_path)
    judged: dict[str, set[str]] = {}
    assert replay_engine(head, UNTOUCHED, judged=judged) == (0, "")
    assert (judged.get(CTEST), judged.get(CHAT)) == ({"runs", "jobs"}, {"runs"})


def test_a_landing_that_moves_the_engine_passes_with_both_workflows_green(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    head = pull_request(tmp_path, "ragon-engine")
    monkeypatch.chdir(tmp_path)
    judged: dict[str, set[str]] = {}
    assert replay_engine(head, {}, judged=judged) == (0, "")
    assert (judged.get(CTEST), judged.get(CHAT)) == ({"runs", "jobs"}, {"runs", "jobs"})


@pytest.mark.parametrize(
    ("hosted", "message"),
    [
        *(
            ({CTEST: [job("select"), ended("engine-ctest", end)]}, f"{CTEST}: workflow concluded")
            for end in ("failure", "cancelled")
        ),
        *(
            ({CHAT: [job(SERVER_BUILD), ended(HAND_RUN, end)]}, f"{CHAT}: workflow concluded")
            for end in ("failure", "cancelled")
        ),
        ({CTEST: None}, f"missing or incomplete: {CTEST}"),
        ({CHAT: None}, f"missing or incomplete: {CHAT}"),
        ({CTEST: [job("select")]}, "engine-ctest: missing"),
        ({CHAT: [job(SERVER_BUILD)]}, f"{HAND_RUN}: missing"),
        # Only the workflow's own green selection excuses a skipped job, and only that job.
        ({CTEST: [ended("engine-ctest", "skipped")]}, "select: missing"),
        (
            {CTEST: [ended("select", "skipped"), ended("engine-ctest", "skipped")]},
            "select: completed / skipped",
        ),
        ({CHAT: [job(SERVER_BUILD), ended(HAND_RUN, "skipped")]}, "completed / skipped"),
    ],
)
def test_a_landing_that_moves_the_engine_is_stopped_by_a_red_or_missing_job(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, hosted: dict, message: str
) -> None:
    head = pull_request(tmp_path, "ragon-engine", "docs/example.md")
    monkeypatch.chdir(tmp_path)
    code, errors = replay_engine(head, hosted)
    assert code == 1
    assert message in errors


@pytest.mark.parametrize("pattern", workflow(CHAT)[True]["pull_request"]["paths"])
def test_every_path_the_chat_workflow_watches_makes_its_run_required(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, pattern: str
) -> None:
    head = pull_request(tmp_path, pattern.replace("**", "deeper/new.json"))
    monkeypatch.chdir(tmp_path)
    code, errors = replay_engine(head, UNTOUCHED)
    assert (code, f"missing or incomplete: {CHAT}" in errors) == (1, True)


def test_an_engine_run_that_exists_counts_even_when_nothing_asked_for_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    head = pull_request(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    red = {**UNTOUCHED, CHAT: [job(SERVER_BUILD), ended(HAND_RUN, "failure")]}
    code, errors = replay_engine(head, red)
    assert (code, f"{CHAT}: workflow concluded failure" in errors) == (1, True)


@pytest.mark.parametrize("missing", [CTEST, CHAT, WORKFLOW])
def test_a_missing_run_without_a_path_filter_is_never_excused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, missing: str
) -> None:
    head = pull_request(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    code, errors = replay_engine(head, {missing: None}, event="merge_group")
    assert (code, f"missing or incomplete: {missing}" in errors) == (1, True)


def test_a_missing_run_is_not_excused_when_the_change_cannot_be_judged(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    head = pull_request(tmp_path, "docs/example.md")
    monkeypatch.chdir(tmp_path)
    code, errors = replay_engine("b" * 40, UNTOUCHED)
    assert (code, "not the merge of the requested head" in errors) == (1, True)
    chat = tmp_path / ".github/workflows" / CHAT
    source = chat.read_text(encoding="utf-8")
    chat.write_text(source.replace("- .gitmodules", '- "!.gitmodules"'), encoding="utf-8")
    code, errors = replay_engine(head, UNTOUCHED)
    assert (code, "path filter not understood: !.gitmodules" in errors) == (1, True)
