"""The engine's real-server contracts: which must exist, the hand run on a GB10, and the check of its record.

GitHub's runners have no GB10, so a person runs the contracts there and commits the record
(docs/dev/engine-hand-run.md). `list` and `check` need no GPU and run on hosted runners.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import socket
import subprocess
import sys
import xml.etree.ElementTree as ET
from collections.abc import Iterable
from datetime import UTC, datetime
from pathlib import Path

# Kept by hand beside the engine's own list, so that a contract deleted there is noticed as well as a new one.
REQUIRED = frozenset(
    {
        "tiny_chat",
        "tiny_chat_fields",
        "tiny_context_limit",
        "tiny_drafter",
        "tiny_kv_pool",
        "tiny_memory_gate",
        "tiny_request_span",
        "tiny_sessions",
        "tiny_structured",
        "tiny_tokenizer",
    }
)
# One hold of the GPU lock lasts at most ten minutes. A run cut here is a partial record.
HOLD_SECONDS = 570
# CTest keeps 1,024 bytes of a passing test by default, which cuts pytest's closing summary.
OUTPUT_BYTES = 10_000_000
# The words of CTest's JUnit report: a passed test is "run".
CTEST_PASSED, CTEST_FAILED = "run", "fail"
CUT = re.compile(
    r"\[This part of the test output was removed since it exceeds the threshold of \d+ bytes\.\]"
)
COUNT = r"\d+ [a-z]+(?: passed)?"
SUMMARY = re.compile(
    rf"^(?:=+ )?({COUNT}(?:, {COUNT})*) in \d+(?:\.\d+)?s(?: \([\d:]+\))?(?: =+)?$", re.MULTILINE
)
CLEAN = re.compile(r"\d+ (?:passed|warnings?|subtests passed)")


def contracts(registered: Path) -> set[str]:
    """The tiny_ tests in CTest's own inventory of a configured engine."""
    tests = json.loads(registered.read_text(encoding="utf-8"))["tests"]
    return {test["name"] for test in tests if test["name"].startswith("tiny_")}


def differences(names: Iterable[str], where: str) -> list[str]:
    """Contracts that are required but not in `names`, and the other way round."""
    found = set(names)
    problems = []
    if missing := sorted(REQUIRED - found):
        problems.append(f"missing in {where}: {', '.join(missing)}")
    if unknown := sorted(found - REQUIRED):
        problems.append(
            f"in {where} but not required by scripts/engine_hand_run.py: {', '.join(unknown)}"
        )
    return problems


def summary_problem(output: str) -> str | None:
    """Why pytest's closing summary does not say that every case passed, or None."""
    summaries = SUMMARY.findall(output)
    if not summaries:
        return "missing pytest summary"
    for counts in summaries:
        if bad := [part for part in counts.split(", ") if not CLEAN.fullmatch(part)]:
            return f"pytest reports {', '.join(bad)}"
        if not re.search(r"\b[1-9]\d* passed\b", counts):
            return "pytest passed no case"
    return None


def judge(case: ET.Element) -> str | None:
    """Why this CTest result is not a pass, or None. Every case of a contract must have passed."""
    status = case.get("status")
    if status == CTEST_FAILED or case.find("failure") is not None:
        return "failed"
    if status != CTEST_PASSED or case.find("skipped") is not None:
        return "CTest did not run it"
    output = case.findtext("system-out", "")
    return "truncated CTest output" if CUT.search(output) else summary_problem(output)


def verdict(results: bytes) -> list[str]:
    """What keeps a CTest report from proving every required contract."""
    try:
        cases = ET.fromstring(results).findall("testcase")
    except ET.ParseError as error:
        return [f"results.xml cannot be read: {error}"]
    problems = differences([case.get("name", "") for case in cases], "the results")
    for case in cases:
        if reason := judge(case):
            problems.append(f"{case.get('name', '')}: {reason}")
    return problems


def check(records: Path, pin: str, named: str | None, digest: str | None) -> list[str]:
    """What keeps the recorded hand run from standing for `pin`; `named` and `digest` come from a manual start."""
    if named is not None and named != pin:
        return [f"stale: the hand run named is of engine {named!r}, this commit pins {pin}"]
    folder = records / pin
    try:
        record = json.loads((folder / "record.json").read_text(encoding="utf-8"))
        results = (folder / "results.xml").read_bytes()
        commit, tests, recorded = (
            record[key] for key in ("engine_commit", "tests", "results_sha256")
        )
        listed = {str(name) for name in tests}
    except FileNotFoundError as error:
        return [
            f"no hand run on a GB10 is recorded for engine {pin}: {Path(error.filename).name} is missing"
        ]
    except (KeyError, TypeError, ValueError) as error:
        return [f"record.json of engine {pin} cannot be read: {error!r}"]
    problems = []
    if commit != pin:
        problems.append(f"stale: the record is of engine {commit}, this commit pins {pin}")
    actual = hashlib.sha256(results).hexdigest()
    if recorded != actual:
        problems.append(f"results.xml has SHA-256 {actual}, the record says {recorded}")
    if digest is not None and digest != actual:
        problems.append(f"results.xml has SHA-256 {actual}, the manual start names {digest!r}")
    return problems + differences(listed, "the record's test list") + verdict(results)


def run(engine: Path, build: Path, records: Path) -> list[str]:
    """Run every contract of a finished engine_server_build.sh on this machine's GPU and write the record."""
    commit = subprocess.check_output(
        ["git", "-C", str(engine), "rev-parse", "HEAD"], text=True
    ).strip()
    changed = subprocess.check_output(
        ["git", "-C", str(engine), "status", "--porcelain", "--untracked-files=no"], text=True
    )
    built = (build / "commit").read_text(encoding="utf-8").strip()
    if changed or built != commit:
        return [f"the build is of {built}, the checkout is {commit} with changes {changed!r}"]
    folder = records / commit
    folder.mkdir(parents=True)
    report = (build / "tiny-results.xml").resolve()
    # Without a registered contract CTest writes no report; the record then shows an empty one.
    report.write_text("<testsuite/>\n", encoding="utf-8")
    command = [
        "ctest", "--no-tests=error", "--output-on-failure",
        "--test-output-size-passed", str(OUTPUT_BYTES), "--test-output-size-failed", str(OUTPUT_BYTES),
        "--stop-time", datetime.fromtimestamp(datetime.now().timestamp() + HOLD_SECONDS).strftime("%H:%M:%S"),
        "-R", "^tiny_", "--output-junit", str(report),
    ]  # fmt: skip
    started = datetime.now(UTC)
    code = subprocess.run(command, cwd=build / "server", check=False).returncode
    finished = datetime.now(UTC)
    # The record is public: it names neither the machine nor its user.
    text = report.read_text(encoding="utf-8", errors="replace")
    home = Path.home()
    for private, public in (
        (str(home), "~"),
        (f"pytest-of-{home.name}", "pytest-of-user"),
        (socket.gethostname(), "gb10"),
    ):
        text = text.replace(private, public)
    results = text.encode()
    (folder / "results.xml").write_bytes(results)
    record = {
        "engine_commit": commit,
        "tests": sorted(contracts(build / "registered.json")),
        "results_sha256": hashlib.sha256(results).hexdigest(),
        "server_sha256": hashlib.sha256((build / "server/ragon-serve").read_bytes()).hexdigest(),
        "ctest_exit": code,
        "started": started.isoformat(timespec="seconds"),
        "finished": finished.isoformat(timespec="seconds"),
    }
    (folder / "record.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    return check(records, commit, None, None)


def main(argv: list[str] | None = None) -> int:
    """Run one subcommand; exit 1 with one line per problem."""
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    listing = commands.add_parser(
        "list", help="compare the required contracts with the engine's own list"
    )
    listing.add_argument("registered", type=Path, help="registered.json of engine_server_build.sh")
    listing.set_defaults(
        action=lambda args: differences(contracts(args.registered), "the pinned engine")
    )
    running = commands.add_parser("run", help="run the contracts on this GB10 and write the record")
    running.add_argument("engine", type=Path)
    running.add_argument("build", type=Path)
    running.add_argument("records", type=Path)
    running.set_defaults(action=lambda args: run(args.engine, args.build, args.records))
    checking = commands.add_parser("check", help="check the recorded hand run of an engine commit")
    checking.add_argument("records", type=Path)
    checking.add_argument("pin")
    checking.add_argument("--named", help="the engine commit a manual start names")
    checking.add_argument("--sha256", help="the results checksum a manual start names")
    checking.set_defaults(
        action=lambda args: check(args.records, args.pin, args.named, args.sha256)
    )
    args = parser.parse_args(argv)
    problems = args.action(args)
    lines = [f"::error::{problem}" for problem in problems]
    sys.stdout.write("\n".join(lines or [f"All {len(REQUIRED)} real-server contracts: ok"]) + "\n")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
