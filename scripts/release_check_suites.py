#!/usr/bin/env python3
"""The env-gated suites of the release check, switched on, failing when one skips or is not armed.

pytest's own run of these suites is green when every real-program test is skipped: the conformance,
sidecar, Keycloak, forge, desktop-parity and installer tests run only behind environment switches
that no ordinary run sets. This script sets each switch (the ones that name a binary or a node come
from the environment of the real node it runs on), runs the suite, and fails when

  * a switch that needs a value is missing (the gate is not armed: that is a failure, not a pass),
  * pytest fails, or runs no test, or
  * any test of the group was skipped (a `skip` in the junit file).

    release_check_suites.py [--only NAME ...] [--list]

Arming (all on the node): RAGON_CONFORM_RAGON, RAGON_T9_BINARY and RAGON_TEST_MAKENSIS name built
files; RAGON_SIDECAR_LIVE names the platform, RAGON_SIDECAR_WEB_URL and RAGON_SIDECAR_FORGE_SSH the
live node's web port and forge ssh port; RAGON_VOICE_COOKIE is the paired cookie of the speech cases.
RAGON_KEYCLOAK_CONTAINER_TESTS and RAGON_FORGE_CONTAINER_TESTS are set here.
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


SUITES: tuple[Suite, ...] = (
    Suite("remote-conform", ("tests/test_remote_conform_t*.py",), needs=("RAGON_CONFORM_RAGON",)),
    Suite(
        "sidecars",
        ("tests/test_sidecar_conformance.py", "tests/test_sidecar_conformance_web.py"),
        needs=("RAGON_SIDECAR_LIVE", "RAGON_SIDECAR_WEB_URL", "RAGON_SIDECAR_FORGE_SSH", "RAGON_VOICE_COOKIE"),
    ),
    Suite(
        "keycloak",
        ("tests/test_accounts_enterprise_keycloak.py",),
        sets={"RAGON_KEYCLOAK_CONTAINER_TESTS": "1"},
    ),
    Suite("forge-private", ("tests/test_forge_private.py",), sets={"RAGON_FORGE_CONTAINER_TESTS": "1"}),
    Suite("desktop-parity", ("tests/test_desktop_parity.py",), needs=("RAGON_T9_BINARY",)),
    Suite("windows-installer", ("tests/test_windows_installer.py",), needs=("RAGON_TEST_MAKENSIS",)),
)


def unarmed(suite: Suite, environ: dict[str, str]) -> list[str]:
    """The switches the node did not provide (a named file must also exist)."""
    missing = []
    for key in suite.needs:
        value = environ.get(key, "")
        file_switch = key in ("RAGON_CONFORM_RAGON", "RAGON_T9_BINARY", "RAGON_TEST_MAKENSIS")
        if not value or (file_switch and not Path(value).is_file()):
            missing.append(key)
    return missing


def junit_counts(path: Path) -> tuple[int, int, int]:
    """(tests, skipped, failed+errors) of a pytest junit file."""
    root = ET.parse(path).getroot()
    suites = [root] if root.tag == "testsuite" else list(root.iter("testsuite"))
    tests = sum(int(s.get("tests", 0)) for s in suites)
    skipped = sum(int(s.get("skipped", 0)) for s in suites)
    bad = sum(int(s.get("failures", 0)) + int(s.get("errors", 0)) for s in suites)
    return tests, skipped, bad


def verdict(suite: Suite, missing: list[str], counts: tuple[int, int, int] | None, rc: int | None) -> str | None:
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


def run(suite: Suite, environ: dict[str, str]) -> str | None:
    """Run one suite; return the failure reason or None."""
    missing = unarmed(suite, environ)
    if missing:
        return verdict(suite, missing, None, None)
    with tempfile.TemporaryDirectory() as tmp:
        report = Path(tmp) / "junit.xml"
        files = sorted(str(p.relative_to(ROOT)) for t in suite.targets for p in ROOT.glob(t))
        cmd = [sys.executable, "-m", "pytest", *files, "-q", "-rs", "-p", "no:cacheprovider", f"--junitxml={report}"]
        proc = subprocess.run(cmd, cwd=ROOT, env={**environ, **suite.sets}, check=False)
        if not report.is_file():
            return f"pytest wrote no report (exit {proc.returncode})"
        return verdict(suite, [], junit_counts(report), proc.returncode)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--only", nargs="*", default=[], help="suite names to run (default: all)")
    parser.add_argument("--list", action="store_true", help="print the suites and their switches")
    args = parser.parse_args(argv)
    if args.list:
        for s in SUITES:
            print(f"{s.name}: needs {' '.join(s.needs) or '-'}; sets {' '.join(s.sets) or '-'}")
        return 0
    chosen = [s for s in SUITES if not args.only or s.name in args.only]
    failed = 0
    for suite in chosen:
        reason = run(suite, dict(os.environ))
        print(f"RELEASE_CHECK_SUITE {suite.name}: {'PASS' if reason is None else 'FAIL (' + reason + ')'}", flush=True)
        failed += reason is not None
    return 1 if failed or not chosen else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
