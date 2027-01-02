#!/usr/bin/env python3
"""Refuse incomplete required GitHub Actions jobs for an exact commit."""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from typing import Any, Final
from urllib.parse import urlencode

CLIENT_TARGETS: Final = ("x86_64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin")
WINDOWS_TARGETS: Final = ("aarch64-pc-windows-msvc", "x86_64-pc-windows-msvc")
DESK_TARGETS: Final = (*CLIENT_TARGETS, "aarch64-unknown-linux-gnu", "x86_64-pc-windows-msvc")
RELEASE_LOCALES: Final = (
    "en",
    "zh",
    "hi",
    "es",
    "ar",
    "fr",
    "bn",
    "pt",
    "id",
    "ur",
    "ru",
    "de",
    "ja",
    "pcm",
    "mr",
    "vi",
    "te",
    "sw",
    "ha",
    "tr",
)
COMPLETED: Final = "completed"
SUCCESS: Final = "success"
SKIPPED: Final = "skipped"
LANDING: Final = "landing"
SELECT: Final = "select"
MERGE_GROUP: Final = "merge_group"
PULL_REQUEST: Final = "pull_request"
BUILD_HOSTS: Final = "build-hosts"
# The step ran, and every test that failed in it fails on the line without the change too.
KNOWN_RED: Final = "known-red"
APP_STEPS: Final = {
    "desktop/ui": ("desktop/ui-types", "desktop/ui"),
    "desktop/electron": ("desktop/electron-types", "desktop/electron"),
    "ide/vscode": ("ide/vscode-types", "ide/vscode-package", "ide/vscode"),
}
LANDING_JOBS: Final = {
    "rust-lint.yml": (
        "lint (ragon-web-rs)",
        "lint (ragon-code-rs)",
        "lint (ragon-docs-rs)",
        "lint (ragon-docs-rs/eval/rustpdf)",
        "lint-watchdog",
    ),
    "search-service-conformance.yml": ("conformance",),
    # Green while it only warns; it goes red on a lowered number once tests/coverage/floors.toml says so.
    "coverage-change.yml": ("Coverage of the changed code",),
    # Both test the pinned engine. They start for every landing, and their `select` job skips the others
    # when the landing leaves the engine alone (see `touches_engine`).
    "engine-ctest.yml": (SELECT, "engine-ctest"),
    "engine-chat.yml": (
        SELECT,
        "Pinned server build and contract list (no GPU)",
        "Recorded GB10 run of the pinned server",
    ),
}
# The files each engine workflow tests, as Git path patterns: a landing that changes one needs its jobs.
# This script is among them because it makes that choice.
ENGINE_PATHS: Final = {
    "engine-ctest.yml": (
        "ragon-engine",
        "dreamference/hardware/model_matrix_registry.py",
        ".gitmodules",
        ".github/release-engine-windows.json",
        ".github/release-engine-macos.json",
        ".github/workflows/engine-ctest.yml",
        "scripts/engine_host_ctest.sh",
        "scripts/engine_ctest_classes",
        "scripts/engine_ctest_classes.py",
        "scripts/required_ci_jobs.py",
    ),
    "engine-chat.yml": (
        "ragon-engine",
        ".gitmodules",
        ".github/engine-hand-runs/**",
        ".github/workflows/engine-chat.yml",
        "scripts/engine_hand_run.py",
        "scripts/engine_hand_run_plugin/**",
        "scripts/engine_server_build.sh",
        "scripts/required_ci_jobs.py",
    ),
}
DESKTOP_SIGNIN_STEP: Final = "Packaged desktop sign-in"
FIRST_SIGNIN_STEP: Final = "Packaged first sign-in"
# The release check's sign-in rows (tracker #862): the platform, the jobs that build it (by the start of
# their name) and the steps of each such job that sign in for real. A job can be green with the step
# skipped or taken out of the workflow, so the steps are checked by name.
SIGNIN_ROWS: Final = (
    (
        "Web",
        "build / ragon",
        (
            "Gate browser sign-in against the real accounts service",
            "Test web sign-in in all browser engines",
        ),
    ),
    ("Linux app", "build / desktop (", (DESKTOP_SIGNIN_STEP, FIRST_SIGNIN_STEP)),
    ("Windows app", "build / windows / Desktop app - ", (DESKTOP_SIGNIN_STEP, FIRST_SIGNIN_STEP)),
    ("Mac app", "build / desktop-mac / Mac preview - ", (DESKTOP_SIGNIN_STEP, FIRST_SIGNIN_STEP)),
)
ENABLED: Final = "true"
# 0.9.12 has no desktop app for Windows on Arm; windows.yml leaves its row out of the matrix.
WITHOUT_ARM_APP_VERSION: Final = "0.9.12"
ARM_APP_JOB: Final = "windows / Desktop app - aarch64-pc-windows-msvc"
HOSTED_WINDOWS: Final = "github"


def release_build_jobs(
    inputs: dict[str, bool | str], *, mac_engine_staged: str, windows_runner_configured: bool
) -> list[str]:
    """Use the declared release plan, independently of the jobs GitHub returned."""
    if inputs["run_tests"] is not True:
        raise ValueError("release builds require run_tests=true")
    jobs = ["test", "python-dist", "messengers-e2e / messengers-e2e"]
    jobs.extend(
        f"Python node wheel ({arch}, {python})"
        for arch in ("amd64", "arm64")
        for python in ("3.11", "3.12")
    )
    jobs.extend(
        f"desktop-remote-awake / Keep-awake ({runner})" for runner in ("macos-15", "windows-2025")
    )
    if not inputs["skip_release_notes"]:
        jobs.extend(f"release-note-row ({locale})" for locale in RELEASE_LOCALES)
    if inputs["build_ragon"]:
        jobs.extend(("ragon", "ragon-crates", "web-account-e2e / account-page"))
        jobs.append("matrix-bridge / provisioned-homeserver")
        jobs.extend(linux_desktop_jobs(inputs))
    jobs.extend(windows_jobs(inputs, windows_runner_configured))
    if inputs["build_desk"]:
        jobs.extend(f"desk-bundles / {target}" for target in DESK_TARGETS)
    if inputs["build_ide_extension"]:
        jobs.append("ide-extension / vsix")
    if inputs["build_mac_engine"]:
        jobs.append("mac-engine / Mac engine (staged or built)")
        if mac_engine_staged != ENABLED:
            jobs.append("mac-engine / Mac engine (Apple silicon)")
            jobs.append("mac-engine / Mac engine (signing)")
            jobs.append("mac-engine / Mac engine (shipped file)")
            jobs.append("mac-engine / Image-search daemon (packed runtime)")
    jobs.extend(client_jobs(inputs))
    jobs.extend(stop_revert_jobs(inputs))
    return [f"build / {name}" for name in jobs]


def linux_desktop_jobs(inputs: dict[str, bool | str]) -> list[str]:
    """List each desktop package that the Linux matrix was asked to build."""
    if not inputs["build_desktop"]:
        return []
    if not str(inputs["desktop_runner"]).endswith("-arm"):
        return ["desktop (amd64)"]
    if inputs["build_clients"]:
        return ["desktop (arm64)", "desktop (amd64)"]
    return ["desktop (arm64)"]


def client_jobs(inputs: dict[str, bool | str]) -> list[str]:
    """List hosted client and DMG jobs from the matrices after staging exclusions."""
    if not inputs["build_clients"]:
        return []
    targets = (
        json.loads(str(inputs["client_targets"])) if inputs["client_targets"] else CLIENT_TARGETS
    )
    jobs = [f"ragon-clients / {target}" for target in targets]
    jobs.extend(
        f"ragon-clients / Homebrew install - {target}"
        for target in targets
        if target.endswith("-apple-darwin")
    )
    if inputs["build_mac_preview"]:
        arches = json.loads(str(inputs["dmg_arches"])) if inputs["dmg_arches"] else ("arm64", "x64")
        jobs.extend(f"desktop-mac / Mac preview - {arch}" for arch in arches)
    return jobs


def stop_revert_jobs(inputs: dict[str, bool | str]) -> list[str]:
    """List the packaged Stop and Revert jobs; the macOS one runs on a staged DMG too."""
    jobs = []
    if inputs["build_mac_preview"] and inputs["build_clients"]:
        jobs.append("Packaged Stop and Revert (macOS)")
    if inputs["build_windows"]:
        jobs.append("Packaged Stop and Revert (Windows)")
    return jobs


def windows_jobs(inputs: dict[str, bool | str], runner_configured: bool) -> list[str]:
    """List each Windows matrix leg and the engine job when armed."""
    if not inputs["build_windows"]:
        return []
    jobs = ["windows / Fit check (fit.ps1, PowerShell 5.1)"]
    jobs.extend(
        f"windows / {name} - {target}"
        for target in WINDOWS_TARGETS
        for name in ("Tools", "ragon", "Install and air gap", "Desktop app")
    )
    if inputs.get("version") == WITHOUT_ARM_APP_VERSION:
        jobs.remove(ARM_APP_JOB)
    jobs.extend(
        f"windows / Sidecar archive / {part}" for part in ("Forge", "Voice", "Programs", "Archive")
    )
    if inputs["windows_engine_runner"] or (
        inputs["windows_x64_runner"] != HOSTED_WINDOWS and runner_configured
    ):
        jobs.append("windows / Node engine - windows-gfx1151")
    return jobs


def api_json(endpoint: str, *, paginate: bool = False) -> dict[str, Any] | list[dict[str, Any]]:
    """Read GitHub REST data without sending any writes."""
    command = ["gh", "api"]
    if paginate:
        command.extend(("--paginate", "--slurp"))
    result = subprocess.run(
        [*command, endpoint], check=True, capture_output=True, text=True, timeout=60
    )
    return json.loads(result.stdout)


def check_required_jobs(
    jobs: list[dict[str, Any]],
    required: list[str] | tuple[str, ...],
    *,
    head: str,
    run_id: int,
    attempt: int,
    may_skip: bool = False,
) -> list[str]:
    """Return one refusal reason per required job lacking unambiguous success.

    `may_skip` admits skipped jobs, but never a skipped `select`: that job says why the others skipped.
    """
    failures: list[str] = []
    for name in required:
        matches = [job for job in jobs if job["name"] == name]
        if len(matches) != 1:
            failures.append(f"{name}: {'missing' if not matches else 'ambiguous job name'}")
            continue
        job = matches[0]
        if (
            job.get("head_sha") != head
            or job.get("run_id") != run_id
            or job.get("run_attempt") != attempt
        ):
            failures.append(f"{name}: job belongs to a different commit, run or attempt")
        elif (
            may_skip
            and name != SELECT
            and (job.get("status"), job.get("conclusion")) == (COMPLETED, SKIPPED)
        ):
            continue
        elif job.get("status") != COMPLETED or job.get("conclusion") != SUCCESS:
            failures.append(
                f"{name}: {job.get('status') or 'no status'} / {job.get('conclusion') or 'no conclusion'}"
            )
        elif type(job.get("runner_id")) is not int or job["runner_id"] <= 0:
            failures.append(f"{name}: no runner was assigned")
    return failures


def signin_rows(jobs: list[dict[str, Any]], required: list[str]) -> tuple[list[str], list[str]]:
    """Return one line per platform's sign-in row, and one refusal per step that did not pass."""
    lines: list[str] = []
    failures: list[str] = []
    for platform, start, steps in SIGNIN_ROWS:
        exact = not start.endswith((" ", "("))
        planned = [
            name for name in required if (name == start if exact else name.startswith(start))
        ]
        bad = [
            f"Sign-in on {platform}: {name}: {step}: {result}"
            for name in planned
            for step in steps
            if (result := step_result(jobs, name, step)) != SUCCESS
        ]
        failures.extend(bad)
        outcome = "failed" if bad else "passed"
        lines.append(f"Sign-in on {platform}: {outcome if planned else 'not built in this run'}")
    return lines, failures


def step_result(jobs: list[dict[str, Any]], name: str, step: str) -> str:
    """Return the conclusion of the one step called `step` in the one job called `name`."""
    found = [
        record
        for job in jobs
        if job["name"] == name
        for record in job.get("steps") or []
        if record["name"] == step
    ]
    if len(found) != 1:
        return "ambiguous step name" if found else "missing"
    return found[0].get("conclusion") or "no conclusion"


def paginated_records(endpoint: str, key: str) -> list[dict[str, Any]]:
    """Read every record, refusing inconsistent pagination."""
    pages = api_json(endpoint, paginate=True)
    if not isinstance(pages, list) or not pages:
        raise ValueError(f"{key} response was not a nonempty paginated JSON array")
    records = [record for page in pages for record in page[key]]
    if any(page["total_count"] != len(records) for page in pages):
        raise ValueError(f"{key} response was incomplete or changed during pagination")
    return records


def touches_engine(workflow: str, event: str, base: str, head: str) -> bool:
    """Tell whether the checked-out landing changes a file that this engine workflow tests.

    The workflow's `select` job and the landing check both ask here, so they cannot disagree. A pull
    request is judged by GitHub's merge of its head against that merge's first parent. Anything else is
    judged by the checked-out head against `base`. What cannot be read counts as a change.
    """
    tip = "HEAD"
    if event == PULL_REQUEST:
        base, tip = "HEAD^1", "HEAD^2"
    git = ["git", "rev-parse", "--verify", tip]
    found = subprocess.run(git, check=False, stdout=subprocess.PIPE, text=True, timeout=60)
    if found.stdout.strip() != head:
        return True
    git = ["git", "diff", "--quiet", "--no-renames", "--ignore-submodules=none", base, "HEAD", "--"]
    paths = [f":(top,glob){path}" for path in ENGINE_PATHS[workflow]]
    return subprocess.run([*git, *paths], check=False, timeout=60).returncode != 0


def landing_title(event: str, pull_request: int | None, merge: str) -> str:
    """Name the runs of this landing: the `run-name` of every required workflow makes the same text.

    All workflows of one event have one `github.sha`: GitHub's merge of the pull request, or the head of
    the merge group. Neither the commit of a run nor the pull requests GitHub lists with it say which
    merge it tested.
    """
    if (event == PULL_REQUEST) != (pull_request is not None):
        raise ValueError("a pull request, and only a pull request, needs its number")
    if not re.fullmatch(r"[0-9a-f]{40}", merge):
        raise ValueError("landing requires the full commit SHA of the tested merge")
    return f"{event} {pull_request or 'none'} {merge}"


def latest_landing_runs(
    repo: str, head: str, event: str, title: str
) -> dict[str, dict[str, Any] | None]:
    """Find the newest run of each required workflow that has exactly the landing's title."""
    runs = {}
    query = urlencode({"head_sha": head, "event": event, "per_page": 100})
    for workflow in LANDING_JOBS:
        endpoint = f"repos/{repo}/actions/workflows/{workflow}/runs?{query}"
        matches = paginated_records(endpoint, "workflow_runs")
        if any(
            run["head_sha"] != head
            or run["path"] != f".github/workflows/{workflow}"
            or run["event"] != event
            for run in matches
        ):
            raise ValueError(
                f"{workflow}: workflow runs did not match the requested head and event"
            )
        own = [run for run in matches if run.get("display_title") == title]
        runs[workflow] = max(own, key=lambda run: run["id"], default=None)
    return runs


def landing_runs_ready(
    repo: str, head: str, event: str, title: str, wait_seconds: int
) -> dict[str, dict[str, Any]]:
    """Allow concurrent workflows to finish, with a deadline for missing runs."""
    deadline = time.monotonic() + wait_seconds
    while True:
        runs = latest_landing_runs(repo, head, event, title)
        ready = {
            workflow: run
            for workflow, run in runs.items()
            if run is not None and run["status"] == COMPLETED
        }
        if len(ready) == len(runs):
            return ready
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            pending = ", ".join(workflow for workflow in runs if workflow not in ready)
            raise ValueError(
                f"required workflows missing or incomplete: {pending}. Only a run with the title "
                f"'{title}' counts. If the base branch moved, start the workflows for the new merge: "
                "push a commit, or close and reopen the pull request, or queue it again. "
                "Re-running an old run tests its old merge."
            )
        time.sleep(min(20, remaining))


def landing_failures(
    repo: str, head: str, event: str, base: str, title: str, wait_seconds: int
) -> list[str]:
    """Verify every checked-in landing requirement against this merge of a pull request or group."""
    if not re.fullmatch(r"[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+", repo):
        raise ValueError("landing requires an owner/repository name")
    if not re.fullmatch(r"[0-9a-f]{40}", head):
        raise ValueError("landing requires a full commit SHA")
    runs = landing_runs_ready(repo, head, event, title, wait_seconds)
    counted = ", ".join(f"{workflow} {run['id']}" for workflow, run in runs.items())
    sys.stdout.write(f"Runs with the title '{title}': {counted}\n")
    failures = []
    for workflow, run in runs.items():
        if run["conclusion"] != SUCCESS:
            failures.append(f"{workflow}: workflow concluded {run['conclusion']}")
            continue
        endpoint = f"repos/{repo}/actions/runs/{run['id']}"
        jobs = paginated_records(
            f"{endpoint}/attempts/{run['run_attempt']}/jobs?per_page=100", "jobs"
        )
        failures.extend(
            f"{workflow}: {failure}"
            for failure in check_required_jobs(
                jobs,
                LANDING_JOBS[workflow],
                head=head,
                run_id=run["id"],
                attempt=run["run_attempt"],
                may_skip=workflow in ENGINE_PATHS
                and not touches_engine(workflow, event, base, head),
            )
        )
    if not failures and runs != latest_landing_runs(repo, head, event, title):
        raise ValueError("landing workflow runs changed during verification")
    return failures


def build_host_steps(plan: dict[str, Any]) -> list[str]:
    """List the steps that a landing's test plan asks of the build hosts, whatever they reported."""
    apps = plan["node"]
    if unknown := sorted(set(apps) - set(APP_STEPS)):
        raise ValueError(f"no steps are known for {', '.join(unknown)}")
    steps = ["python"] if plan["python"] else []
    if plan["crates"] or plan["alone"]:
        steps.append("rust")
    steps.extend(step for app, names in APP_STEPS.items() if apps.get(app) for step in names)
    if not steps:
        raise ValueError("the landing plan has no tests")
    return steps


def build_host_failures(report: dict[str, Any], head: str) -> tuple[list[str], int]:
    """Verify the test steps that a landing program ran on build hosts, where GitHub has no run of the head.

    The report is {"head": SHA, "plan": {"python", "node", "crates", "alone"}, "steps": [{"name", "conclusion"}]}.
    """
    if not re.fullmatch(r"[0-9a-f]{40}", head):
        raise ValueError("landing requires a full commit SHA")
    if report["head"] != head:
        raise ValueError("the report belongs to a different commit")
    required = build_host_steps(report["plan"])
    failures = []
    for name in required:
        count = sum(step["name"] == name for step in report["steps"])
        if count != 1:
            failures.append(f"{name}: {'ambiguous step name' if count else 'missing'}")
    failures.extend(
        f"{step['name']}: {step['conclusion'] or 'no conclusion'}"
        for step in report["steps"]
        if step["conclusion"] not in (SUCCESS, KNOWN_RED)
    )
    return failures, len(required)


def release_failures() -> tuple[list[str], str, int]:
    """Verify the current build attempt using the declared release plan."""
    head = os.environ["GITHUB_SHA"]
    run_id = int(os.environ["GITHUB_RUN_ID"])
    attempt = int(os.environ["GITHUB_RUN_ATTEMPT"])
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run_id}"
    required = release_build_jobs(
        json.loads(os.environ["BUILD_INPUTS"]),
        mac_engine_staged=os.environ["MAC_ENGINE_STAGED"],
        windows_runner_configured=os.environ["WINDOWS_RUNNER_CONFIGURED"] == ENABLED,
    )
    jobs = paginated_records(f"{endpoint}/attempts/{attempt}/jobs?per_page=100", "jobs")
    rows, signin_failures = signin_rows(jobs, required)
    sys.stdout.write("".join(f"{row}\n" for row in rows))
    return (
        check_required_jobs(jobs, required, head=head, run_id=run_id, attempt=attempt)
        + signin_failures,
        head,
        len(required),
    )


def main() -> int:
    """Check a landing head, on GitHub or on build hosts, or the current release build attempt."""
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    landing = modes.add_parser(LANDING)
    landing.add_argument("--repo", required=True)
    landing.add_argument("--head", required=True)
    landing.add_argument("--event", choices=(PULL_REQUEST, MERGE_GROUP), default=MERGE_GROUP)
    landing.add_argument("--base", default="", help="the commit a merge group starts from")
    landing.add_argument("--merge", required=True, help="github.sha of the event: the tested merge")
    landing.add_argument("--pull-request", type=int, help="its number, for a pull_request event")
    landing.add_argument("--wait-seconds", type=int, default=0)
    select = modes.add_parser(
        SELECT, help="print run=true if this landing needs the workflow's jobs"
    )
    select.add_argument("--workflow", choices=tuple(ENGINE_PATHS), required=True)
    select.add_argument("--event", required=True)
    select.add_argument("--base", required=True)
    select.add_argument("--head", required=True)
    hosts = modes.add_parser(BUILD_HOSTS, help="check a landing program's report, read from stdin")
    hosts.add_argument("--head", required=True)
    modes.add_parser("release-build")
    args = parser.parse_args()
    outcome = "passed"
    try:
        if args.mode == LANDING:
            head = args.head
            title = landing_title(args.event, args.pull_request, args.merge)
            failures = landing_failures(
                args.repo, head, args.event, args.base, title, args.wait_seconds
            )
            count = sum(map(len, LANDING_JOBS.values()))
            outcome = "passed or had nothing to test"
        elif args.mode == SELECT:
            run = touches_engine(args.workflow, args.event, args.base, args.head)
            sys.stdout.write(f"run={str(run).lower()}\n")
            return 0
        elif args.mode == BUILD_HOSTS:
            head = args.head
            failures, count = build_host_failures(json.load(sys.stdin), head)
        else:
            failures, head, count = release_failures()
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        sys.stderr.write(f"Required CI jobs could not be verified: {error}\n")
        return 1
    if failures:
        for failure in failures:
            sys.stderr.write(f"Required CI job failed: {failure}\n")
        return 1
    sys.stdout.write(f"All {count} required CI jobs {outcome} on {head}.\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
