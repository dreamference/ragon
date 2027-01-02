#!/usr/bin/env python3
"""The env-gated suites of the release check, switched on, failing when one skips or is not armed.

pytest's own run of these suites is green when every real-program test is skipped: the conformance,
sidecar, Keycloak, forge, desktop-parity and installer tests run only behind environment switches
that no ordinary run sets. This script sets each switch (the ones that name a binary or a node come
from the environment of the real node it runs on), runs the suite, and fails when

  * a switch that needs a value is missing (the gate is not armed: that is a failure, not a pass),
  * pytest fails, or runs no test, or
  * any test of the group was skipped (a `skip` in the junit file).

One exception, for the release NAMED_NOT_RUN names and no other: its live searches at public engines may
stay off (the machine then says RAGON_SIDECAR_LIVE_SEARCH_OK=0). They are printed by name as NOT RUN;
every other skip and every failure still fails the suite.

    release_check_suites.py [--only NAME ...] [--list]

Without --only the default suites run; --only without a name runs none and is no error (a second attempt
of the release check with nothing left to do). RAGON_SUITE_PARTS, set by the workflow, is the folder where
each suite leaves its row (scripts/suite_parts.py).

Candidate: RAGON_CANDIDATE_VERSION names the release under test; the binaries RAGON_CONFORM_RAGON,
RAGON_T9_BINARY and RAGON_E2E_RAGON must print it from `--version` (the workflow unpacks them from the build's artifacts).

Arming (all on the node; .github/scripts/release_check_machine.sh sets a machine up): RAGON_CONFORM_RAGON,
RAGON_T9_BINARY, RAGON_E2E_RAGON and RAGON_TEST_MAKENSIS name built files; RAGON_CONFORM_CODEX names the unmodified
Codex of the pinned release, the reference remote-conform compares with, and RAGON_CONFORM_HERMETIC_PRIMARY=1 says
the machine is a primary of its own that sees no other node (without the two, most of remote-conform skips);
RAGON_SIDECAR_LIVE names the platform (RAGON_SIDECAR_LIVE_SEARCH_OK=1 permits its searches), RAGON_SIDECAR_WEB_URL and RAGON_SIDECAR_FORGE_SSH the
live node's web port and forge ssh port; RAGON_IMAGE_SECRET is the node's image-search credential,
RAGON_SIDECAR_ON_NODE=1 says the run is on that node, and
RAGON_SIDECAR_PIDS maps each sidecar to its listener's PID (tests/data/sidecar_conformance/README.md).
RAGON_E2E_PLAYWRIGHT_DIR is a node-provided switch (the directory holding the browser test runner's node_modules).
RAGON_REMOTE_REACHABILITY_BIN_DIR holds the pinned NetBird client and server extracted by the workflow.
RAGON_KEYCLOAK_CONTAINER_TESTS and RAGON_FORGE_CONTAINER_TESTS are set here.
The workflow runs web-candidate as a step of its own: RAGON_ASK_ENGINE_PORT is the loopback port of a resident
ragon-engine and RAGON_ASK_CONF_ARGS the arguments of scripts/ask_conformance_run.py for the seeded Admin node, whose
server must be RAGON_E2E_RAGON itself for the whole run: nothing listens at --url before it, and --reset with
ask_conformance_node.py --serve starts it there and records its process. Pass --candidate-browser-origin for the
seeded remote-reach URL when it differs from --url. Both origins must be served by that same process.
The release build runs web-signin separately with its freshly built RAGON_WEB_SIGNIN_NODE example.
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


@dataclass(frozen=True)
class Suite:
    """One env-gated group: its files, the switches it needs from the node, the ones set here."""

    name: str
    targets: tuple[str, ...]
    needs: tuple[str, ...] = ()
    sets: dict[str, str] = field(default_factory=dict)
    # Skips that are by design, matched on the junit skip message: the live image-search cases refuse
    # to reach engines a runner cannot see (tests/sidecar_conformance.py `before`); the same cases
    # run, and are counted, against the fixture upstreams.
    allowed_skips: tuple[str, ...] = ()
    explicit_only: bool = False
    # Submodules whose files the suite reads; the workflow fetches each of them.
    submodules: tuple[str, ...] = ()
    # Archives the suite makes itself while it runs: nobody can compare them before, so it always runs.
    makes: tuple[str, ...] = ()


LIVE_IMAGE_SKIP = "its cases run on fixture upstreams only"

# 0.9.11: a public engine that refuses stops the live searches after the first one, by their own rule
# (stop at the first refusal, no retry). (release, suite) -> (the switch that may say 0, its skip message).
NAMED_NOT_RUN = {
    ("0.9.11", "sidecars"): (
        "RAGON_SIDECAR_LIVE_SEARCH_OK",
        "live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1",
    ),
}

WEB_CANDIDATE_CASES = (
    "test_the_web_composer_sends_and_shows_an_ask_turn_that_survives_a_reload",
    "test_ask_ragon_in_admin_runs_review_and_confirm_on_the_real_node",
)


SUITES: tuple[Suite, ...] = (
    Suite(
        "remote-conform",
        ("tests/test_remote_conform_t*.py",),
        needs=("RAGON_CONFORM_RAGON", "RAGON_CONFORM_CODEX", "RAGON_CONFORM_HERMETIC_PRIMARY"),
    ),
    Suite(
        "remote-reachability",
        ("tests/test_remote_reachability_live.py",),
        needs=("RAGON_REMOTE_REACHABILITY_BIN_DIR",),
    ),
    # An unmodified codex lists and installs from the plugin mirror with no vendor route.
    Suite(
        "plugin-mirror",
        ("tests/test_plugin_mirror_proof.py",),
        needs=("RAGON_CONFORM_CODEX",),
        makes=("plugins-mirror.tar.zst",),
    ),
    Suite(
        "sidecars",
        ("tests/test_sidecar_conformance.py", "tests/test_sidecar_conformance_web.py"),
        needs=(
            "RAGON_SIDECAR_LIVE",
            "RAGON_SIDECAR_ON_NODE",
            "RAGON_SIDECAR_LIVE_SEARCH_OK",
            "RAGON_SIDECAR_WEB_URL",
            "RAGON_SIDECAR_FORGE_SSH",
            "RAGON_IMAGE_SECRET",
            "RAGON_SIDECAR_PIDS",
        ),
        allowed_skips=(LIVE_IMAGE_SKIP,),
    ),
    Suite(
        "keycloak",
        ("tests/test_accounts_enterprise_keycloak.py",),
        sets={"RAGON_KEYCLOAK_CONTAINER_TESTS": "1"},
    ),
    Suite(
        "keycloak-browser",
        ("tests/test_accounts_enterprise_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_KEYCLOAK_CONTAINER_TESTS": "1", "RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "admin-support-bundle",
        ("tests/test_admin_support_bundle_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "admin-member-job",
        ("tests/test_admin_member_job_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "admin-signin-page",
        ("tests/test_admin_signin_page_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "company-signin-page",
        ("tests/test_accounts_signin_company_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    # The four terminal rows of the first sign-in (specs/DREAMFERENCE_AUTH.md section 18.1).
    Suite(
        "first-sign-in-terminal",
        ("tests/test_first_sign_in_terminal.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    # A node that stops, loses its primary or has no accounts (specs/DREAMFERENCE_AUTH.md section 9).
    Suite(
        "node-restart-and-outage",
        (
            "tests/test_accounts_restart_and_outage.py",
            "tests/test_accounts_service_unit.py",
            "tests/test_secondary_page_browser.py",
            "tests/test_node_without_accounts.py",
        ),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "web-user-service",
        (
            "tests/test_web_user_service.py::test_the_service_starts_serves_sign_in_stops_and_starts_again",
        ),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "night-shift-systemd",
        (
            "tests/test_web_user_service.py::test_a_night_task_runs_on_the_paired_primary_and_its_branch_comes_back",
            "tests/test_web_user_service.py::test_the_enabled_night_runs_through_the_release_web_scheduler",
            "tests/test_web_user_service.py::test_a_release_night_uses_three_attempts_and_the_default_systemd_limit",
        ),
        needs=("RAGON_E2E_RAGON", "RAGON_BIN"),
        sets={
            "RAGON_E2E_REQUIRE": "1",
            "RAGON_E2E_NIGHT": "1",
            "RAGON_NIGHT_DEFAULT_SYSTEMD": "1",
        },
        explicit_only=True,
    ),
    Suite(
        "admin-developer",
        ("tests/test_admin_developer_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
        submodules=("codex",),
    ),
    Suite(
        "admin-storage-browser",
        ("tests/test_admin_storage_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "admin-host-browser",
        ("tests/test_admin_host_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "admin-placement-browser",
        ("tests/test_admin_placement_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "work-composer-browser",
        ("tests/test_work_composer_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "phone-page-browser",
        ("tests/test_phone_page_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    # The throwaway Forgejo: private repositories, then a backup restored elsewhere and compared (#150).
    Suite(
        "forge-private",
        ("tests/test_forge_private.py", "tests/test_forge_backup.py"),
        sets={"RAGON_FORGE_CONTAINER_TESTS": "1"},
    ),
    Suite(
        "forge-signin-browser",
        ("tests/test_forge_signin_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1", "RAGON_FORGE_CONTAINER_TESTS": "1"},
    ),
    Suite(
        "refine-exec",
        ("tests/test_ragon_refine_exec.py",),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite("desktop-parity", ("tests/test_desktop_parity.py",), needs=("RAGON_T9_BINARY",)),
    Suite(
        "memory-sessions",
        ("tests/test_ragon_memory_across_sessions.py",),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "launcher-accounts",
        ("tests/test_accounts_cli_binary.py",),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "mcp-flat-tools",
        ("tests/test_ragon_mcp_flat_tools.py",),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "cloud-attempts",
        ("tests/test_cloud_attempt_picker_tui.py",),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "node-slash",
        ("tests/test_ragon_node_slash.py",),
        needs=("RAGON_E2E_RAGON",),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "admin-pages",
        ("tests/test_admin_pages_browser.py",),
        needs=("RAGON_E2E_RAGON", "RAGON_E2E_PLAYWRIGHT_DIR"),
        sets={"RAGON_E2E_REQUIRE": "1"},
    ),
    Suite(
        "windows-installer", ("tests/test_windows_installer.py",), needs=("RAGON_TEST_MAKENSIS",)
    ),
    Suite(
        "web-signin",
        ("tests/test_web_signin_real.py",),
        needs=("RAGON_WEB_SIGNIN_NODE",),
        explicit_only=True,
    ),
    Suite(
        "web-candidate",
        ("tests/test_web_ask_browser_gated.py",),
        needs=(
            "RAGON_ASK_ENGINE_PORT",
            "RAGON_E2E_RAGON",
            "RAGON_E2E_PLAYWRIGHT_DIR",
            "RAGON_ASK_CONF_ARGS",
        ),
        sets={"RAGON_RELEASE_GATE": "1"},
        explicit_only=True,
    ),
)


FILE_SWITCHES = (
    "RAGON_CONFORM_CODEX",
    "RAGON_CONFORM_RAGON",
    "RAGON_T9_BINARY",
    "RAGON_TEST_MAKENSIS",
    "RAGON_E2E_RAGON",
    "RAGON_WEB_SIGNIN_NODE",
    "RAGON_BIN",
)
# The switches that name a folder of tested programs.
FOLDER_SWITCHES = ("RAGON_REMOTE_REACHABILITY_BIN_DIR",)


def default_names() -> list[str]:
    """The suites that run when none is named."""
    return [suite.name for suite in SUITES if not suite.explicit_only]


def unarmed(suite: Suite, environ: dict[str, str]) -> list[str]:
    """The switches the node did not provide (a named file must also exist)."""
    missing = []
    for key in suite.needs:
        value = environ.get(key, "")
        file_switch = key in FILE_SWITCHES
        if not value or (file_switch and not Path(value).is_file()):
            missing.append(key)
    return missing


def unfetched(suite: Suite, root: Path) -> list[str]:
    """The submodules the suite reads that this checkout does not hold (an empty folder, or none)."""
    return [name for name in suite.submodules if not any(root.glob(f"{name}/*"))]


def junit_counts(path: Path, allowed: tuple[str, ...] = ()) -> tuple[int, int, int]:
    """(tests, skipped, failed+errors) of a pytest junit file; skips whose message contains an `allowed` text are not counted."""
    root = ET.parse(path).getroot()
    suites = [root] if root.tag == "testsuite" else list(root.iter("testsuite"))
    tests = sum(int(s.get("tests", 0)) for s in suites)
    bad = sum(int(s.get("failures", 0)) + int(s.get("errors", 0)) for s in suites)
    skipped = sum(int(s.get("skipped", 0)) for s in suites)
    for case in root.iter("testcase"):
        for skip in case.findall("skipped"):
            message = skip.get("message", "") + (skip.text or "")
            skipped -= any(a in message for a in allowed)
    return tests, skipped, bad


def web_candidate_receipt_error(path: Path) -> str | None:
    """Require one passing receipt for each named real-node browser case."""
    cases = list(ET.parse(path).getroot().iter("testcase"))
    for name in WEB_CANDIDATE_CASES:
        matched = [
            case
            for case in cases
            if case.get("name") == name
            and case.get("classname") == "tests.test_web_ask_browser_gated"
        ]
        if len(matched) != 1 or any(
            matched[0].find(kind) is not None for kind in ("skipped", "failure", "error")
        ):
            return f"expected one passing browser receipt for {name}"
    return None


def skipped_with(path: Path, text: str) -> list[str]:
    """The names of the tests a pytest junit file lists as skipped with a message containing `text`."""
    return [
        case.get("name", "")
        for case in ET.parse(path).getroot().iter("testcase")
        for skip in case.findall("skipped")
        if text in skip.get("message", "") + (skip.text or "")
    ]


def verdict(
    suite: Suite, missing: list[str], counts: tuple[int, int, int] | None, rc: int | None
) -> str | None:
    """None when the suite passed; else the reason it did not."""
    if missing:
        return f"not armed: {', '.join(missing)} not set on this node"
    assert counts is not None and rc is not None
    tests, skipped, bad = counts
    if tests == 0:
        return "ran no tests"
    if skipped:
        return f"{skipped} of {tests} tests skipped"
    if bad or rc != 0:
        return f"{bad} failed (pytest exit {rc})"
    return None


CANDIDATE_BINARIES = ("RAGON_CONFORM_RAGON", "RAGON_T9_BINARY", "RAGON_E2E_RAGON", "RAGON_BIN")


def _normal(version: str) -> str:
    """`0.9.8+1` and `0.9.8.1` are one release (the published v0.9.8.1 printed Cargo's stamp)."""
    return version.replace("+", ".")


def identity_error(suite: Suite, environ: dict[str, str]) -> str | None:
    """Why a binary under test is not the candidate's: its `--version` must name RAGON_CANDIDATE_VERSION."""
    named = [k for k in CANDIDATE_BINARIES if k in suite.needs]
    if not named:
        return None
    want = environ.get("RAGON_CANDIDATE_VERSION", "")
    if not want:
        return "not armed: RAGON_CANDIDATE_VERSION not set (the candidate under test is unnamed)"
    for key in named:
        try:
            done = subprocess.run(
                [environ[key], "--version"], capture_output=True, text=True, check=False, timeout=60
            )
        except OSError as err:  # not an executable of this platform: it cannot be the candidate
            return f"{key} is not runnable ({err}), so it is not the candidate {want}"
        last = (done.stdout.strip().splitlines() or [""])[-1].split()
        got = last[-1] if last else ""
        if done.returncode != 0 or _normal(got) != _normal(want):
            return f"{key} is version '{got}', not the candidate {want}"
    return None


def run(suite: Suite, environ: dict[str, str]) -> str | None:
    """Run one suite; return the failure reason or None."""
    switch, text = NAMED_NOT_RUN.get(
        (environ.get("RAGON_CANDIDATE_VERSION", ""), suite.name), ("", "")
    )
    missing = unarmed(suite, environ)
    if missing:
        return verdict(suite, missing, None, None)
    if absent := unfetched(suite, ROOT):
        return f"submodule not fetched: {', '.join(absent)} (git submodule update --init --depth 1 NAME)"
    wrong = identity_error(suite, environ)
    if wrong:
        return wrong
    with tempfile.TemporaryDirectory() as tmp:
        report = Path(tmp) / "junit.xml"
        targets = []
        for target in suite.targets:
            file, separator, case = target.partition("::")
            paths = [Path(file)] if Path(file).is_absolute() else list(ROOT.glob(file))
            if separator and not paths:
                return f"no test files matched {file}"
            targets.extend(f"{path}{separator}{case}" for path in paths)
        if not targets:
            return "no test files matched"
        cmd = [
            sys.executable,
            "-m",
            "pytest",
            *sorted(targets),
            "-q",
            "-rs",
            "-p",
            "no:cacheprovider",
            f"--junitxml={report}",
        ]
        if suite.name == "web-candidate":
            cmd.extend(("-k", " or ".join(WEB_CANDIDATE_CASES)))
        proc = subprocess.run(cmd, cwd=ROOT, env={**environ, **suite.sets}, check=False)
        if not report.is_file():
            return f"pytest wrote no report (exit {proc.returncode})"
        if suite.name == "web-candidate":
            if missing_receipt := web_candidate_receipt_error(report):
                return missing_receipt
        allowed = suite.allowed_skips
        if environ.get(switch) == "0":
            allowed += (text,)
            names = skipped_with(report, text)
            print(
                f"::warning::RELEASE_CHECK_SUITE {suite.name}: NOT RUN, {len(names)} live searches: {', '.join(names)}",
                flush=True,
            )
        return verdict(suite, [], junit_counts(report, allowed), proc.returncode)


def _note(folder: str, name: str, state: str, cause: str = "") -> str | None:
    """Write the suite's row for the next attempt and the join; the reason when that fails."""
    import suite_parts  # beside this script; only the release check needs it

    return suite_parts.note(folder, name, state, cause, sys.modules[__name__])


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--only",
        nargs="*",
        action="extend",
        help="suite names to run (not given: the node suites; given without a name: none)",
    )
    parser.add_argument("--list", action="store_true", help="print the suites and their switches")
    args = parser.parse_args(argv)
    if args.list:
        for s in SUITES:
            print(f"{s.name}: needs {' '.join(s.needs) or '-'}; sets {' '.join(s.sets) or '-'}")
        return 0
    names = default_names() if args.only is None else args.only
    unknown = [n for n in names if n not in {s.name for s in SUITES}]
    if unknown:
        print(
            f"unknown suite name(s): {' '.join(unknown)}; known: {' '.join(s.name for s in SUITES)}",
            file=sys.stderr,
        )
        return 2
    twice = sorted({n for n in names if names.count(n) > 1})
    if twice:
        print(f"suite name(s) given twice: {' '.join(twice)}", file=sys.stderr)
        return 2
    if args.only == []:
        print("no suite is selected: nothing to run", flush=True)
        return 0
    chosen = [s for s in SUITES if s.name in names]
    folder = os.environ.get("RAGON_SUITE_PARTS", "")
    failed = 0
    for suite in chosen:
        # A suite whose row cannot be written is not run: its result would count for nothing.
        reason = _note(folder, suite.name, "begin") if folder else None
        if reason is None:
            reason = run(suite, dict(os.environ))
            if folder:
                cause = "not armed" if (reason or "").startswith("not armed") else "failed"
                unwritten = _note(folder, suite.name, "red" if reason else "green", cause)
                reason = reason or unwritten
        print(
            f"RELEASE_CHECK_SUITE {suite.name}: {'PASS' if reason is None else 'FAIL (' + reason + ')'}",
            flush=True,
        )
        failed += reason is not None
    return 1 if failed or not chosen else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
