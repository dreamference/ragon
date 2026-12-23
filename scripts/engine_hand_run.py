"""The engine's real-server contracts: which must exist, the hand run on a GB10, and the check of its record.

GitHub's runners have no GB10, so a person runs the contracts there and commits the record
(docs/dev/engine-hand-run.md). `list` and `check` need no GPU and run on hosted runners.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import xml.etree.ElementTree as ET
from collections import Counter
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
# Everything CTest writes into that report, by element. Anything else could hide a result from the check.
SUITE = "testsuite"
REPORT = {
    SUITE: {"testcase"},
    "testcase": {"properties", "failure", "skipped", "system-out"},
    "properties": {"property"},
}
CUT = re.compile(
    r"\[This part of the test output was removed since it exceeds the threshold of \d+ bytes\.\]"
)
COUNT = r"\d+ [a-z]+(?: passed)?"
SUMMARY = re.compile(
    rf"^(?:=+ )?({COUNT}(?:, {COUNT})*) in \d+(?:\.\d+)?s(?: \([\d:]+\))?(?: =+)?$", re.MULTILINE
)
# Pytest's list of outcomes (-r) stands once under this title, between what the tests printed and the summary.
OUTCOMES = re.compile(r"^=+ short test summary info =+$", re.MULTILINE)
PASSED = re.compile(r"^PASSED (.+)$", re.MULTILINE)
CLEAN = re.compile(r"\d+ (?:passed|warnings?|subtests passed)")


def contracts(registered: Path) -> list[str]:
    """The tiny_ tests in CTest's own inventory of a configured engine, one entry per registration."""
    tests = json.loads(registered.read_text(encoding="utf-8"))["tests"]
    return sorted(test["name"] for test in tests if test["name"].startswith("tiny_"))


def differences(names: Iterable[str], where: str) -> list[str]:
    """Where `names` are not exactly the required contracts, each once."""
    found = Counter(names)
    problems = []
    if missing := sorted(REQUIRED - found.keys()):
        problems.append(f"missing in {where}: {', '.join(missing)}")
    if repeated := sorted(name for name, count in found.items() if count > 1):
        problems.append(f"more than once in {where}: {', '.join(repeated)}")
    if unknown := sorted(found.keys() - REQUIRED):
        problems.append(
            f"in {where} but not required by scripts/engine_hand_run.py: {', '.join(unknown)}"
        )
    return problems


def plain_environment() -> dict[str, str]:
    """This environment without what could make pytest find or run fewer cases."""
    return {name: value for name, value in os.environ.items() if not name.startswith("PYTEST_")}


def source_cases(engine: Path, commit: str) -> dict[str, list[str]]:
    """Every contract's cases as pytest node IDs from the engine's root, from its own files at `commit`.

    pytest's default discovery finds them, whatever a configuration file says. Exits when they cannot be read.
    """
    git = ["git", "-C", str(engine)]
    head = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
    if head != commit or subprocess.check_output(
        [*git, "status", "--porcelain", "--", "tests/server"], text=True
    ):
        sys.exit(f"::error::{engine} is not a clean checkout of engine {commit}")
    folder = engine / "tests/server"
    files = [folder / f"{name}.py" for name in sorted(REQUIRED)]
    if missing := [file.stem for file in files if not file.is_file()]:
        sys.exit(f"::error::engine {commit} has no tests/server file for: {', '.join(missing)}")
    command = [
        sys.executable, "-B", "-m", "pytest", "--collect-only", "-q", "-p", "no:cacheprovider",
        "-c", os.devnull, "--rootdir", str(engine), *map(str, files),
    ]  # fmt: skip
    listed = subprocess.run(
        command, env=plain_environment(), capture_output=True, text=True, check=False
    )
    if listed.returncode:
        sys.exit(f"::error::pytest cannot list the engine's cases:\n{listed.stdout}{listed.stderr}")
    cases: dict[str, list[str]] = {name: [] for name in sorted(REQUIRED)}
    for line in listed.stdout.splitlines():
        file, separator, _ = line.partition("::")
        if separator:
            cases[Path(file).stem].append(line)
    return cases


def summary_problem(output: str) -> str | None:
    """What pytest's closing summary counts besides passed cases, or None."""
    summaries = SUMMARY.findall(output)
    if not summaries:
        return "missing pytest summary"
    for counts in summaries:
        if bad := [part for part in counts.split(", ") if not CLEAN.fullmatch(part)]:
            return f"pytest reports {', '.join(bad)}"
    return None


def case_problem(output: str, expected: list[str]) -> str | None:
    """Where the cases that pytest names as passed differ from the `expected` ones, or None."""
    if not expected:
        return "the engine has no cases for it"
    _, *lists = OUTCOMES.split(output)
    if len(lists) > 1:
        return f"{len(lists)} lists of outcomes"
    closing = SUMMARY.search(lists[0]) if lists else None
    names = PASSED.findall(lists[0][: closing.start()]) if closing else []
    passed, wanted = Counter(names), Counter(expected)
    problems = []
    if lost := sorted((wanted - passed).elements()):
        problems.append(f"no pass of {', '.join(lost)}")
    if extra := sorted((passed - wanted).elements()):
        problems.append(f"passed, but not one of its cases: {', '.join(extra)}")
    if closing and not problems and not closing[1].startswith(f"{len(names)} passed"):
        problems.append(f"pytest names {len(names)} passed cases, but counts {closing[1]}")
    return "; ".join(problems) or None


def judge(case: ET.Element, expected: list[str]) -> str | None:
    """Why this CTest result is not a pass, or None. Exactly the `expected` cases must have passed."""
    status = case.get("status")
    if status == CTEST_FAILED or case.find("failure") is not None:
        return "failed"
    if status != CTEST_PASSED or case.find("skipped") is not None:
        return "CTest did not run it"
    if (named := case.get("classname")) != case.get("name"):
        return f"its classname is {named!r}"
    if (outputs := len(case.findall("system-out"))) > 1:
        return f"{outputs} outputs"
    output = case.findtext("system-out", "")
    if CUT.search(output):
        return "truncated CTest output"
    return summary_problem(output) or case_problem(output, expected)


def foreign(root: ET.Element) -> str | None:
    """What a report holds that CTest does not write there, or None."""
    if root.tag != SUITE:
        return f"it starts with {root.tag}"
    for parent in root.iter():
        for child in parent:
            if child.tag not in REPORT.get(parent.tag, ()):
                return f"{child.tag} in {parent.tag}"
    return None


def verdict(results: bytes, cases: dict[str, list[str]]) -> list[str]:
    """What keeps a CTest report from proving every case of every required contract."""
    try:
        report = ET.fromstring(results)
    except ET.ParseError as error:
        return [f"results.xml cannot be read: {error}"]
    if other := foreign(report):
        return [f"results.xml is not a CTest report: {other}"]
    # The rows come first: a contract that ran twice has two rows, each with all its cases passed.
    if problems := differences([case.get("name", "") for case in report], "the results"):
        return problems
    for case in report:
        name = case.get("name", "")
        if reason := judge(case, cases.get(name, [])):
            problems.append(f"{name}: {reason}")
    return problems


def check(
    records: Path, pin: str, named: str | None, digest: str | None, engine: Path
) -> list[str]:
    """What keeps the recorded hand run from standing for `pin`; `named` and `digest` come from a manual start.

    The cases that pytest names in the results are compared one for one with those of `engine`, a checkout of `pin`.
    """
    if named is not None and named != pin:
        return [f"stale: the hand run named is of engine {named!r}, this commit pins {pin}"]
    folder = records / pin
    try:
        record = json.loads((folder / "record.json").read_text(encoding="utf-8"))
        results = (folder / "results.xml").read_bytes()
        commit, tests, recorded, code = (
            record[key] for key in ("engine_commit", "tests", "results_sha256", "ctest_exit")
        )
        listed = [str(name) for name in tests]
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
    if type(code) is not int or code != 0:
        problems.append(f"CTest's exit was {code!r}, not 0")
    problems += differences(listed, "the record's test list")
    return problems + verdict(results, source_cases(engine, pin))


def run(engine: Path, build: Path, records: Path) -> list[str]:
    """Run every contract of a finished engine_server_build.sh on this machine's GPU.

    Only a run that proves them all becomes a record. Another stays in the build directory, and the next run
    replaces it.
    """
    commit = subprocess.check_output(
        ["git", "-C", str(engine), "rev-parse", "HEAD"], text=True
    ).strip()
    changed = subprocess.check_output(
        ["git", "-C", str(engine), "status", "--porcelain", "--untracked-files=no"], text=True
    )
    built = (build / "commit").read_text(encoding="utf-8").strip()
    if changed or built != commit:
        return [f"the build is of {built}, the checkout is {commit} with changes {changed!r}"]
    if (records / commit).exists():
        return [
            f"{records / commit} exists already; remove it first to record engine {commit} again"
        ]
    # What cannot be checked afterwards is refused before the GPU is used.
    source_cases(engine, commit)
    attempts = build / "attempt"
    shutil.rmtree(attempts, ignore_errors=True)
    folder = attempts / commit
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
    # CTest reports a contract by its registered name only. Pytest itself has to say which cases of which file ran.
    root, server = engine.resolve(), (build / "server").resolve()
    environment = plain_environment() | {"PYTEST_ADDOPTS": "-rap"}
    started = datetime.now(UTC)
    code = subprocess.run(command, cwd=server, env=environment, check=False).returncode
    finished = datetime.now(UTC)
    # The record is public: it names neither the machine nor its user.
    text = report.read_text(encoding="utf-8", errors="replace")
    # Pytest names a file from CTest's directory; the record names it from the engine's root, or as foreign to it.
    here = re.escape(os.path.relpath(root, server))
    text = re.sub(rf"^PASSED (?!{here}/)", "PASSED outside the engine: ", text, flags=re.MULTILINE)
    text = re.sub(rf"^PASSED {here}/", "PASSED ", text, flags=re.MULTILINE)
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
        "tests": contracts(build / "registered.json"),
        "results_sha256": hashlib.sha256(results).hexdigest(),
        "server_sha256": hashlib.sha256((build / "server/ragon-serve").read_bytes()).hexdigest(),
        "ctest_exit": code,
        "started": started.isoformat(timespec="seconds"),
        "finished": finished.isoformat(timespec="seconds"),
    }
    (folder / "record.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    problems = check(attempts, commit, None, None, engine)
    if problems:
        problems.append(
            f"no record was written; what ran is in {folder}, and the next run replaces it"
        )
    else:
        shutil.copytree(folder, records / commit)
    return problems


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
    checking.add_argument("engine", type=Path, help="a checkout of the engine at that commit")
    checking.add_argument("--named", help="the engine commit a manual start names")
    checking.add_argument("--sha256", help="the results checksum a manual start names")
    checking.set_defaults(
        action=lambda args: check(args.records, args.pin, args.named, args.sha256, args.engine)
    )
    args = parser.parse_args(argv)
    problems = args.action(args)
    lines = [f"::error::{problem}" for problem in problems]
    sys.stdout.write("\n".join(lines or [f"All {len(REQUIRED)} real-server contracts: ok"]) + "\n")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
