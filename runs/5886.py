#!/usr/bin/env python3
"""Runs rows of the first-sign-in matrix (specs/DREAMFERENCE_AUTH.md section 18.1) on this system.

Usage: 5886.py ROW-ID...    (`5886.py --list` prints the 18 rows and what can run)

RAGON_E2E_RAGON is the candidate's `ragon`, RAGON_E2E_PLAYWRIGHT_DIR a folder with Playwright and its
Chromium. Windows needs a candidate with the integration guard that keeps certificate import
out of the account's root store.

Exit 0: every named row passed. 1: a row failed. 2: a row is unknown, belongs to another system
or has no test yet; then nothing runs, and the row is named.
"""

import os
import platform
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
FILE = "tests/test_first_sign_in_terminal.py"
REFUSED = "test_a_code_that_is_denied_or_runs_out_signs_nobody_in"
SYSTEMS = {"Linux": "linux", "Darwin": "mac", "Windows": "windows"}
ROWS = {
    "terminal-password": ("test_a_first_sign_in_by_password_holds_after_a_restart",),
    "terminal-code": (
        "test_a_first_sign_in_by_one_time_code_holds_after_a_restart",
        f"{REFUSED}[denied]",
        f"{REFUSED}[expired]",
    ),
    "terminal-key": ("test_a_first_sign_in_by_api_key_holds_until_the_key_is_revoked",),
    "terminal-company": ("test_a_first_sign_in_by_the_company_account_holds_after_a_restart",),
    "desktop-password": (),
    "desktop-company": (),
}


def refusal(row, here):
    """Why `row` cannot run on the system `here`, or an empty text."""
    surface, _, system = row.rpartition("-")
    if surface not in ROWS or system not in SYSTEMS.values():
        return "no such row"
    if system != here:
        return f"this system is {here}"
    if not ROWS[surface]:
        return "no test of the packaged app is written for it"
    return ""


def passed(row):
    """Whether every test of `row` ran and passed; a skip is no pass."""
    tests = ROWS[row.rpartition("-")[0]]
    with tempfile.TemporaryDirectory() as folder:
        report = Path(folder) / "report.xml"
        command = [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider"]
        command += [f"--junitxml={report}", *(f"{FILE}::{test}" for test in tests)]
        env = {
            **os.environ,
            "RAGON_E2E_REQUIRE": "1",
            "PYTHONPATH": str(REPO),
            "PYTHONIOENCODING": "utf-8",
        }
        done = subprocess.run(
            command,
            cwd=REPO,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            check=False,
        )
        cases = ET.parse(report).findall(".//testcase") if report.exists() else []
    clean = all(case.find(tag) is None for case in cases for tag in ("error", "failure", "skipped"))
    sys.stdout.buffer.write(f"----- {row}\n".encode() + done.stdout)
    sys.stdout.buffer.flush()
    return done.returncode == 0 and len(cases) == len(tests) and clean


def main(rows):
    here = SYSTEMS.get(platform.system(), platform.system())
    if rows == ["--list"]:
        for row in (f"{surface}-{system}" for surface in ROWS for system in SYSTEMS.values()):
            print(f"{row}: {refusal(row, here) or 'runs here'}")
        return 0
    refused = {row: refusal(row, here) for row in rows}
    for row, why in refused.items():
        if why:
            print(f"{row}: NOT RUN: {why}")
    if not rows or any(refused.values()):
        return 2
    # Each row has a primary and a computer of its own, so they run side by side.
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = dict(zip(rows, pool.map(passed, rows), strict=True))
    for row, good in results.items():
        print(f"{row}: {'PASS' if good else 'FAIL'}")
    return 0 if all(results.values()) else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
