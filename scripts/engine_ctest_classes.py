"""Pick the host tests of an engine build by class, and require every one of them to run.

The classes come from the engine's own tests/ctest_classes.txt; an engine commit older than that file has its list in
scripts/engine_ctest_classes/<commit>.txt. A registered test without a class is an error, never a test left out.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

HOST = "host"
KINDS = {HOST, "gpu", "model"}
# What a line may end with: nothing, the one backend whose build has the test, or PROXYGEN.
PROXYGEN = "proxygen"  # registered only in a build with proxygen: it may be absent, and is required where registered
MARKERS = {"", "hip", "metal", PROXYGEN}
# CTest's JUnit word for a test that passed.
PASSED = "run"
# The engine's host test that all of its programs are built, the GPU tests' too. `all` builds them and runs nothing;
# the engine's own target `check` would also run the GPU tests.
CHECK_PROGRAMS, ALL = "check_programs", "all"
OLDER = Path(__file__).with_name("engine_ctest_classes")


def read_classes(engine: Path, registered: set[str]) -> dict[str, str]:
    """{test name: class} of this engine commit, without the proxygen tests its build did not register."""
    source = engine / "tests/ctest_classes.txt"
    if not source.exists():
        commit = subprocess.check_output(
            ["git", "-C", str(engine), "rev-parse", "HEAD"], text=True
        ).strip()
        source = OLDER / f"{commit}.txt"
        if not source.exists():
            sys.exit(f"Engine {commit} has no list of its CTest classes")
    classes: dict[str, str] = {}
    names: set[str] = set()
    for line in source.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        kind, _, rest = line.partition(" ")
        name, _, marker = rest.partition(" ")
        if kind not in KINDS or name in {"", *names} or marker not in MARKERS:
            sys.exit(f"{source.name}: malformed line, or a second class for its test: {line!r}")
        names.add(name)
        # This gate makes the CUDA build, which does not have the tests of another backend.
        if not marker or (marker == PROXYGEN and name in registered):
            classes[name] = kind
    return classes


def host_tests(engine: Path, registered: Path) -> list[str]:
    """The host tests; exits when a registered test has no class or a listed host test is not registered."""
    tests = {test["name"] for test in json.loads(registered.read_text(encoding="utf-8"))["tests"]}
    classes = read_classes(engine, tests)
    if unknown := sorted(tests - classes.keys()):
        sys.exit("Unclassified CTests (assign to host, gpu or model): " + ", ".join(unknown))
    host = sorted(name for name, kind in classes.items() if kind == HOST)
    if missing := sorted(set(host) - tests):
        sys.exit("Host tests not registered: " + ", ".join(missing))
    return host


def programs(build: Path, host: list[str], targets: set[str]) -> list[str]:
    """The build targets the host tests' commands name, and `all` for the test that wants every program."""
    found = {ALL} & targets if CHECK_PROGRAMS in host else set()
    for line in (build / "CTestTestfile.cmake").read_text(encoding="utf-8").splitlines():
        match = re.match(r"add_test\((?:\[=*\[)?([^\]\s]+?)(?:\]=*\])? (.*)\)$", line)
        if match and match[1] in host:
            paths = re.findall(rf'"{re.escape(str(build))}/([^"/]+)"', match[2])
            found |= targets.intersection(paths)
    return sorted(found)


def plan(engine: Path, build: Path, registered: Path) -> None:
    """Print the host tests' CTest expression, then their build targets, one per line."""
    host = host_tests(engine, registered)
    listing = subprocess.check_output(
        ["ninja", "-C", str(build), "-t", "targets", "all"], text=True
    )
    targets = {line.partition(":")[0] for line in listing.splitlines()}
    expression = "^(" + "|".join(map(re.escape, host)) + ")$"
    sys.stdout.write("\n".join([expression, *programs(build, host, targets)]) + "\n")


def verify(engine: Path, registered: Path, results: Path) -> None:
    """Exit unless CTest's report has every host test as passed."""
    passed = {
        case.get("name")
        for case in ET.parse(results).iter("testcase")
        if case.get("status") == PASSED and case.find("skipped") is None
    }
    host = host_tests(engine, registered)
    if missing := sorted(set(host) - passed):
        sys.exit("Host tests missing or skipped: " + ", ".join(missing))
    sys.stdout.write(f"All {len(host)} host tests passed\n")


if __name__ == "__main__":
    {"plan": plan, "verify": verify}[sys.argv[1]](*map(Path, sys.argv[2:]))
