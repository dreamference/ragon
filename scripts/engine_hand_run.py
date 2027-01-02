"""The engine's real-server contracts: which must exist, the hand run on a GB10, and the check of its record.

GitHub's runners have no GB10, so a person runs the contracts there and commits the record
(docs/dev/engine-hand-run.md). `list` and `check` need no GPU and run on hosted runners.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from collections import Counter
from collections.abc import Iterable
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# Kept by hand beside the engine's own list, so that a contract deleted there is noticed as well as a new one.
REQUIRED = frozenset(
    {
        "tiny_app_server",
        "tiny_beside",
        "tiny_chat",
        "tiny_chat_fields",
        "tiny_context_limit",
        "tiny_drafter",
        "tiny_drafter_routes",
        "tiny_fairness",
        "tiny_flags",
        "tiny_http",
        "tiny_kv_fp8",
        "tiny_kv_pool",
        "tiny_memory_gate",
        "tiny_paged_flat",
        "tiny_prefix_store",
        "tiny_ragon_run",
        "tiny_repetition",
        "tiny_request_span",
        "tiny_sessions",
        "tiny_structured",
        "tiny_tokenizer",
    }
)
# The only cases that may fail, each with the bug that its strict xfail mark in the engine has to name. An entry goes
# when the engine repairs the bug: a case without the mark, or one that passes, is refused.
KNOWN_FAILURES: dict[str, int] = {}
# One hold of the GPU lock lasts at most ten minutes. A run cut here is a partial record.
HOLD_SECONDS = 570
# CTest keeps 1,024 bytes of a passing test by default, too few to see what a contract did.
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
# CTest puts this at the end of an output it cut. The same words elsewhere are the test's own.
CUT = re.compile(
    r"\[This part of the test output was removed since it exceeds the threshold of \d+ bytes\.\]\s*\Z"
)
# What CTest counts in a run that passed.
TOTALS = {"tests": str(len(REQUIRED)), "failures": "0", "disabled": "0", "skipped": "0"}
# Pytest reports each of these once for a case that ran.
CALL = "call"
PHASES = ("setup", CALL, "teardown")
PASSED = "passed"
# The plugin's word in a listing for a case with a strict xfail mark.
MARKED = "marked"
# Makes every pytest write down its cases. It has its own folder, so that nothing else gets on the import path.
PLUGIN = Path(__file__).resolve().with_name("engine_hand_run_plugin") / "hand_run_cases.py"


def checkout_key() -> str:
    """The build key of this checkout's `ragon`, from the builder's own rule.

    `ragon-admin codex build` writes it beside the program. The Codex source is named by its pin and need not be there.
    """
    pin = subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "HEAD:codex"], text=True)
    # The file alone: its package would import most of the product.
    file = ROOT / "dreamference/runner/codex_branded_builder.py"
    spec = importlib.util.spec_from_file_location("ragon_builder", file)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    named = {"source_commit": classmethod(lambda _: pin.strip())}
    sys.path.insert(0, str(ROOT))  # the builder asks this checkout for its version
    try:
        return str(type("Checkout", (module.CodexBrandedBuilder,), named).build_key())
    finally:
        sys.path.remove(str(ROOT))


def program_problem(key: str) -> str | None:
    """Why a `ragon` built under `key` is not the program of this checkout, or None.

    The builder's key covers every file the program is built from, so another commit with the same files will do.
    """
    if key == (own := checkout_key()):
        return None
    return f"stale: the ragon program has build key {key!r}, this checkout's is {own}"


def record_moved(since: str, pin: str, records: Path) -> bool:
    """Whether HEAD pins another engine than the commit `since`, or has another record of `pin`."""
    paths = ["ragon-engine", str((records / pin).resolve())]
    command = ["git", "-C", str(ROOT), "diff", "--quiet", since, "HEAD", "--", *paths]
    code = subprocess.run(command, check=False).returncode
    if code not in (0, 1):
        sys.exit(f"::error::git cannot compare this commit with {since!r}")
    return code == 1


def checksum(results: bytes, pytests: bytes, server: str, key: str, program: str) -> str:
    """The SHA-256 of what a record rests on: the reports, the server's SHA-256, the program's build key and SHA-256."""
    return hashlib.sha256(results + pytests + f"{server} {key} {program}\n".encode()).hexdigest()


def server_digest(build: Path) -> str:
    """The SHA-256 of the server in an engine_server_build.sh directory."""
    return hashlib.sha256((build / "server/ragon-serve").read_bytes()).hexdigest()


def server_problems(folder: Path, build: Path | None) -> list[str]:
    """Where the record in `folder` names another server than the one in `build`, the directory its run used.

    Another build of the same commit may have other bytes, so a hosted runner's own build is no measure.
    """
    if build is None:
        return []
    try:
        own = server_digest(build)
        named = json.loads((folder / "record.json").read_text(encoding="utf-8"))["server_sha256"]
    except (OSError, KeyError, TypeError, ValueError) as error:
        return [f"the server of the run cannot be compared: {error!r}"]
    return [] if named == own else [f"the server in {build} has SHA-256 {own}, not {named}"]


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


def environment(output: Path) -> dict[str, str]:
    """This environment, in which every pytest writes to `output` and nothing makes it find or run fewer cases."""
    kept = {name: value for name, value in os.environ.items() if not name.startswith("PYTEST_")}
    path = [str(PLUGIN.parent), *filter(None, [kept.get("PYTHONPATH")])]
    return kept | {
        "PYTEST_ADDOPTS": f"-p {PLUGIN.stem}",
        "PYTHONPATH": os.pathsep.join(path),
        "HAND_RUN_CASES": str(output.resolve()),
    }


def processes(output: Path, engine: Path) -> list[tuple[list[str], int | None, list[list[str]]]]:
    """The command, exit status and [case, phase, outcome] reports of every pytest that wrote to `output`.

    A case is named from the engine's root, or as outside of it. Without an exit status pytest did not finish.
    """
    root = engine.resolve()
    found = []
    for file in sorted(output.iterdir()):
        try:
            command, *lines = map(json.loads, file.read_text(encoding="utf-8").splitlines())
        except ValueError:  # cut within a line
            command, lines = [], []
        code = lines.pop() if lines and isinstance(lines[-1], int) else None
        reports = []
        for name, node, phase, outcome in lines:
            path = Path(name)
            inside = path.is_relative_to(root)
            shown = (
                path.relative_to(root).as_posix() if inside else f"outside the engine: {path.name}"
            )
            reports.append([f"{shown}::{node}", phase, outcome])
        found.append((command, code, reports))
    return found


def names_bug(outcome: str, bug: int) -> bool:
    """Whether this is an expected failure whose reason starts with `bug`."""
    return re.match(rf"xfail: bug #{bug}\b", outcome) is not None


def as_expected(case: str, phase: str, outcome: str) -> bool:
    """Whether a case may end a phase so: passed, or for a listed one failing in its call for its own bug."""
    if phase == CALL and case in KNOWN_FAILURES:
        return names_bug(outcome, KNOWN_FAILURES[case])
    return outcome == PASSED


def source_cases(engine: Path, commit: str) -> dict[str, list[str]]:
    """Every contract's cases as pytest node IDs from the engine's root, from its own files at `commit`.

    pytest's default discovery finds them, whatever a configuration file says; a deselected case is one too.
    Exits when they cannot be read, or when a listed known failure is not marked as one there.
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
        "-c", os.devnull, "--rootdir", str(engine), "--confcutdir", str(engine), *map(str, files),
    ]  # fmt: skip
    with tempfile.TemporaryDirectory() as output:
        listed = subprocess.run(
            command, env=environment(Path(output)), capture_output=True, text=True, check=False
        )
        found = processes(Path(output), engine)
    if listed.returncode or len(found) != 1:
        sys.exit(f"::error::pytest cannot list the engine's cases:\n{listed.stdout}{listed.stderr}")
    names = [case for case, phase, _ in found[0][2] if phase != MARKED]
    marks = {case: outcome for case, phase, outcome in found[0][2] if phase == MARKED}
    if unmarked := [
        f"bug #{bug}: {case}"
        for case, bug in KNOWN_FAILURES.items()
        if not names_bug(marks.get(case, ""), bug)
    ]:
        sys.exit(
            f"::error::engine {commit} has no strict xfail mark for a case of KNOWN_FAILURES in "
            f"scripts/engine_hand_run.py; {', '.join(unmarked)}"
        )
    return {
        name: [case for case in names if case.startswith(f"tests/server/{name}.py::")]
        for name in sorted(REQUIRED)
    }


def case_problem(runs: list[dict], expected: list[str]) -> str | None:
    """Why a contract's pytest `runs` are not one in which each `expected` case ended once as it must, or None."""
    if not expected:
        return "the engine has no cases for it"
    if len(runs) != 1:
        return f"{len(runs)} pytest processes recorded, not 1"
    code, reports = runs[0]["exit"], runs[0]["reports"]
    if code is None:
        return "its pytest did not finish"
    if type(code) is not int or code != 0:
        return f"pytest's exit was {code!r}, not 0"
    if bad := [
        f"{case} {outcome} in {phase}"
        for case, phase, outcome in reports
        if not as_expected(case, phase, outcome)
    ]:
        return ", ".join(bad)
    passed = Counter((case, phase) for case, phase, _ in reports)
    wanted = Counter((case, phase) for case in expected for phase in PHASES)
    problems = []
    if lost := sorted({case for case, _ in wanted - passed}):
        problems.append(f"no pass of {', '.join(lost)}")
    if extra := sorted({case for case, _ in passed - wanted}):
        problems.append(f"passed, but not one of its cases: {', '.join(extra)}")
    return "; ".join(problems) or None


def judge(case: ET.Element) -> str | None:
    """Why this CTest result is not a pass, or None."""
    status = case.get("status")
    if status == CTEST_FAILED or case.find("failure") is not None:
        return "failed"
    if status != CTEST_PASSED or case.find("skipped") is not None:
        return "CTest did not run it"
    if (named := case.get("classname")) != case.get("name"):
        return f"its classname is {named!r}"
    if (outputs := len(case.findall("system-out"))) > 1:
        return f"{outputs} outputs"
    return "truncated CTest output" if CUT.search(case.findtext("system-out", "")) else None


def foreign(root: ET.Element) -> str | None:
    """What a report holds that CTest does not write there, or None."""
    if root.tag != SUITE:
        return f"it starts with {root.tag}"
    for parent in root.iter():
        for child in parent:
            if child.tag not in REPORT.get(parent.tag, ()):
                return f"{child.tag} in {parent.tag}"
    return None


def verdict(results: bytes, runs: list[dict], cases: dict[str, list[str]]) -> list[str]:
    """What keeps a CTest report and its pytest `runs` from proving every case of every required contract."""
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
        own = [run for run in runs if run["test"] == name]
        if reason := judge(case) or case_problem(own, cases[name]):
            problems.append(f"{name}: {reason}")
    if strays := [run for run in runs if run["test"] not in REQUIRED]:
        problems.append(f"{len(strays)} pytest processes that no contract registers")
    counted = {name: report.get(name) for name in TOTALS}
    if not problems and counted != TOTALS:
        problems.append(f"CTest's totals are {counted}, not {TOTALS}")
    return problems


def check(
    records: Path,
    pin: str,
    named: str | None,
    digest: str | None,
    engine: Path,
    since: Iterable[str] = (),
) -> list[str]:
    """What keeps the recorded hand run from standing for `pin`; `named` and `digest` come from a manual start.

    The cases that pytest itself recorded are compared one for one with those of `engine`, a checkout of `pin`.
    The program must be this checkout's unless a commit of `since` has this pin and record already: the launcher
    changes many times a day under a pin that has landed.
    """
    if named is not None and named != pin:
        return [f"stale: the hand run named is of engine {named!r}, this commit pins {pin}"]
    folder = records / pin
    try:
        record = json.loads((folder / "record.json").read_text(encoding="utf-8"))
        results, pytests = ((folder / name).read_bytes() for name in ("results.xml", "pytest.json"))
        commit, tests, recorded, code = (
            record[key] for key in ("engine_commit", "tests", "results_sha256", "ctest_exit")
        )
        server, built, program = (
            str(record[key]) for key in ("server_sha256", "ragon_build_key", "ragon_sha256")
        )
        listed = [str(name) for name in tests]
        runs = [
            {
                "test": str(ran["test"]),
                "exit": ran["exit"],
                "reports": [
                    tuple(map(str, (case, phase, end))) for case, phase, end in ran["reports"]
                ],
            }
            for ran in json.loads(pytests)
        ]
    except FileNotFoundError as error:
        return [
            f"no hand run on a GB10 is recorded for engine {pin}: {Path(error.filename).name} is missing"
        ]
    except (KeyError, TypeError, ValueError) as error:
        return [f"the record of engine {pin} cannot be read: {error!r}"]
    problems = []
    if commit != pin:
        problems.append(f"stale: the record is of engine {commit}, this commit pins {pin}")
    if stale := program_problem(built):
        if all(record_moved(earlier, pin, records) for earlier in since):
            problems.append(stale)
        else:
            sys.stdout.write(f"No fault, the pin and its record have landed before: {stale}\n")
    actual = checksum(results, pytests, server, built, program)
    if recorded != actual:
        problems.append(
            f"the run, its server and its program have SHA-256 {actual}, the record says {recorded}"
        )
    if digest is not None and digest != actual:
        problems.append(
            f"the run, its server and its program have SHA-256 {actual}, the manual start names {digest!r}"
        )
    if type(code) is not int or code != 0:
        problems.append(f"CTest's exit was {code!r}, not 0")
    problems += differences(listed, "the record's test list")
    return problems + verdict(results, runs, source_cases(engine, pin))


def built_program_key(program: Path) -> tuple[str, str | None]:
    """Return the program's build key and any reason the build cannot be used."""
    if not program.is_file():
        return "", f"{program} is no file: name the built ragon program that tiny_app_server starts"
    program = program.resolve()
    stamp = program.parent.parent / "build-key"
    if not stamp.is_file():
        return "", f"{program} has no build-key: build it with `ragon-admin codex build`"
    key = stamp.read_text(encoding="utf-8").strip()
    return key, program_problem(key)


def pytest_problem(
    commands: list[tuple[str, list[str]]], server: Path, variables: dict[str, str]
) -> str | None:
    """Check that the Python commands registered by CTest can import pytest."""
    checked: set[tuple[str, ...]] = set()
    for name, words in commands:
        for index in range(1, len(words) - 1):
            if words[index : index + 2] != ["-m", "pytest"]:
                continue
            # Keep the CMake env wrapper and Python options, but start no test.
            launcher = tuple(words[:index])
            if launcher in checked:
                break
            try:
                probe = subprocess.run(
                    [*launcher, "-B", "-c", "import pytest"],
                    cwd=server,
                    env=variables,
                    capture_output=True,
                    check=False,
                    timeout=15,
                )
            except (OSError, subprocess.TimeoutExpired):
                return f"{name}: could not run the registered Python to check for pytest"
            if probe.returncode:
                return f"{name}: the registered Python cannot import pytest"
            checked.add(launcher)
            break
    return None


def run(engine: Path, build: Path, records: Path, program: Path) -> list[str]:
    """Run every contract of a finished engine_server_build.sh on this machine's GPU, with `program` as the `ragon`.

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
    key, problem = built_program_key(program)
    if problem:
        return [problem]
    program = program.resolve()
    digest = hashlib.sha256(program.read_bytes()).hexdigest()
    server_sha256 = server_digest(build)
    # What cannot be checked afterwards is refused before the GPU is used.
    source_cases(engine, commit)
    attempts = build / "attempt"
    output = attempts / "pytest"
    server = build / "server"
    variables = environment(output) | {"RAGON_BIN": str(program)}
    inventory = subprocess.check_output(
        ["ctest", "--show-only=json-v1", "-R", "^tiny_"], cwd=server
    )
    commands = [(test["name"], test.get("command", [])) for test in json.loads(inventory)["tests"]]
    if problem := pytest_problem(commands, server, variables):
        return [problem]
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
    output.mkdir()
    started = datetime.now(UTC)
    code = subprocess.run(command, cwd=server, env=variables, check=False).returncode
    finished = datetime.now(UTC)
    # CTest tells a test neither its name nor its row, so the registered command says whose pytest it was. Two
    # contracts with one command both get its process, and case_problem refuses both.
    runs = []
    for argv, exit_status, reports in processes(output, engine):
        # CMake's env may stand before Python, and Python's own path may be a link: compare what follows it.
        own = argv[1:]
        names = {name for name, words in commands if own and words[-len(own) :] == own}
        runs += [
            {"test": name, "exit": exit_status, "reports": reports}
            for name in sorted(names) or [""]
        ]
    # The record is public: it names neither the machine nor its user.
    text = report.read_text(encoding="utf-8", errors="replace")
    pytests = json.dumps(runs, indent=1) + "\n"
    home = Path.home()
    for private, public in (
        (str(home), "~"),
        (f"pytest-of-{home.name}", "pytest-of-user"),
        (socket.gethostname(), "gb10"),
    ):
        text, pytests = text.replace(private, public), pytests.replace(private, public)
    (folder / "results.xml").write_text(text, encoding="utf-8", newline="\n")
    (folder / "pytest.json").write_text(pytests, encoding="utf-8", newline="\n")
    record = {
        "engine_commit": commit,
        "tests": contracts(build / "registered.json"),
        "results_sha256": checksum(text.encode(), pytests.encode(), server_sha256, key, digest),
        "server_sha256": server_sha256,
        "ragon_build_key": key,
        "ragon_sha256": digest,
        "ctest_exit": code,
        "started": started.isoformat(timespec="seconds"),
        "finished": finished.isoformat(timespec="seconds"),
    }
    (folder / "record.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    problems = check(attempts, commit, None, None, engine) + server_problems(folder, build)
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
    running.add_argument("program", type=Path, help="the ragon program built from this checkout")
    running.set_defaults(
        action=lambda args: run(args.engine, args.build, args.records, args.program)
    )
    checking = commands.add_parser("check", help="check the recorded hand run of an engine commit")
    checking.add_argument("records", type=Path)
    checking.add_argument("pin")
    checking.add_argument("engine", type=Path, help="a checkout of the engine at that commit")
    checking.add_argument("--named", help="the engine commit a manual start names")
    checking.add_argument("--sha256", help="the results checksum a manual start names")
    checking.add_argument(
        "--since",
        action="append",
        default=[],
        help="a commit before the change under check: if one has this pin and record, the program is not compared",
    )
    checking.add_argument(
        "--build",
        type=Path,
        help="the build directory of the run, to compare its server with the record",
    )
    checking.set_defaults(
        action=lambda args: (
            check(args.records, args.pin, args.named, args.sha256, args.engine, args.since)
            + server_problems(args.records / args.pin, args.build)
        )
    )
    args = parser.parse_args(argv)
    problems = args.action(args)
    lines = [f"::error::{problem}" for problem in problems]
    sys.stdout.write("\n".join(lines or [f"All {len(REQUIRED)} real-server contracts: ok"]) + "\n")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
