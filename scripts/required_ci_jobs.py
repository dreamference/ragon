#!/usr/bin/env python3
"""Refuse incomplete required GitHub Actions jobs for an exact commit."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from typing import Any, Final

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
LANDING: Final = "landing"
ENABLED: Final = "true"
HOSTED_WINDOWS: Final = "github"


def release_build_jobs(
    inputs: dict[str, bool | str], *, mac_engine_staged: str, windows_runner_configured: bool
) -> list[str]:
    """Use the declared release plan, independently of the jobs GitHub returned."""
    jobs = ["test", "python-dist"]
    if not inputs["skip_release_notes"]:
        jobs.extend(f"release-note-row ({locale})" for locale in RELEASE_LOCALES)
    if inputs["build_ragon"]:
        jobs.append("ragon")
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
    if inputs["build_clients"]:
        targets = (
            json.loads(str(inputs["client_targets"]))
            if inputs["client_targets"]
            else CLIENT_TARGETS
        )
        jobs.extend(f"ragon-clients / {target}" for target in targets)
        if inputs["build_mac_preview"]:
            arches = (
                json.loads(str(inputs["dmg_arches"])) if inputs["dmg_arches"] else ("arm64", "x64")
            )
            jobs.extend(f"desktop-mac / Mac preview - {arch}" for arch in arches)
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
    if inputs["build_mac_preview"]:
        arches = json.loads(str(inputs["dmg_arches"])) if inputs["dmg_arches"] else ("arm64", "x64")
        jobs.extend(f"desktop-mac / Mac preview - {arch}" for arch in arches)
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


def run_details(endpoint: str) -> dict[str, Any]:
    """Read the metadata for one workflow run."""
    run = api_json(endpoint)
    if not isinstance(run, dict):
        raise ValueError("workflow run response was not a JSON object")
    return run


def check_required_jobs(
    jobs: list[dict[str, Any]], required: list[str], *, head: str, run_id: int, attempt: int
) -> list[str]:
    """Return one refusal reason per required job lacking unambiguous success."""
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
        elif job.get("status") != COMPLETED or job.get("conclusion") != SUCCESS:
            failures.append(
                f"{name}: {job.get('status') or 'no status'} / {job.get('conclusion') or 'no conclusion'}"
            )
        elif not job.get("runner_id"):
            failures.append(f"{name}: no runner was assigned")
    return failures


def main() -> int:
    """Check a completed landing run or the current release build attempt."""
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    landing = modes.add_parser(LANDING)
    landing.add_argument("--repo", required=True)
    landing.add_argument("--head", required=True)
    landing.add_argument("--run-id", type=int, required=True)
    landing.add_argument(
        "--workflow", required=True, help="Expected workflow path, including .github/workflows/"
    )
    landing.add_argument("--require", action="append", required=True, metavar="JOB_NAME")
    modes.add_parser("release-build")
    args = parser.parse_args()
    try:
        if args.mode == LANDING:
            head, run_id, repo = args.head, args.run_id, args.repo
            endpoint = f"repos/{repo}/actions/runs/{run_id}"
            run = run_details(endpoint)
            if run["head_sha"] != head or run["path"] != args.workflow:
                raise ValueError("landing run is for a different commit or workflow")
            if run["status"] != COMPLETED or run["conclusion"] != SUCCESS:
                raise ValueError("landing workflow did not complete successfully")
            attempt = int(run["run_attempt"])
            required = args.require
        else:
            head = os.environ["GITHUB_SHA"]
            run_id = int(os.environ["GITHUB_RUN_ID"])
            attempt = int(os.environ["GITHUB_RUN_ATTEMPT"])
            endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run_id}"
            required = release_build_jobs(
                json.loads(os.environ["BUILD_INPUTS"]),
                mac_engine_staged=os.environ["MAC_ENGINE_STAGED"],
                windows_runner_configured=os.environ["WINDOWS_RUNNER_CONFIGURED"] == ENABLED,
            )
        pages = api_json(f"{endpoint}/attempts/{attempt}/jobs?per_page=100", paginate=True)
        if not isinstance(pages, list):
            raise ValueError("jobs response was not a paginated JSON array")
        jobs = [job for page in pages for job in page["jobs"]]
        failures = check_required_jobs(jobs, required, head=head, run_id=run_id, attempt=attempt)
        if args.mode == LANDING and run_details(endpoint).get("run_attempt") != attempt:
            raise ValueError("landing workflow attempt changed during verification")
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        sys.stderr.write(f"Required CI jobs could not be verified: {error}\n")
        return 1
    if failures:
        for failure in failures:
            sys.stderr.write(f"Required CI job failed: {failure}\n")
        return 1
    sys.stdout.write(
        f"All {len(required)} required CI jobs passed on {head} (run {run_id}, attempt {attempt}).\n"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
