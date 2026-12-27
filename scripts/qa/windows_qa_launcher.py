"""Run one part of the Windows QA run's launcher tests and public page tests.

    windows_qa_launcher.py PART/PARTS

Building ragon and then compiling every launcher test does not fit one job on a hosted Windows
machine: the build took 102 minutes of 150, and on a tree already built the test programs took 67
more (run 51571844823; about 2 minutes for each program, linked with thin LTO). So windows-qa.yml
runs the tests in parts, each compiling only its own programs. The parts come from the files on
disk: a new test file needs no entry here. Cargo runs in $RAGON_EXPORT. A part is red when a cargo
command fails or when no test ran.
"""

import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path
from typing import Final

LAUNCHER: Final = Path(__file__).resolve().parents[2] / "ragon-rs"

# The public page's own files on Windows: real access lists, the lock, the page behind them.
PUBLIC_PAGE: Final = (
    ["-p", "ragon-web-server", "--lib", "--", "public_restart", "windows_access"],
    ["-p", "ragon-web-server", "--test", "public_windows"],
)
# What compiles more than one integration test program: the library with its 1500 tests, and the
# public page tests with the web server built twice.
WEIGHTS: Final = {"--lib": 3, "public page": 3}
RESULT: Final = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored")
ANSI: Final = re.compile(r"\x1b\[[0-9;]*m")


def units() -> list[str]:
    """Everything that has to run once: the library, its doc tests, each test file, the public page."""
    manifest = tomllib.loads((LAUNCHER / "Cargo.toml").read_text(encoding="utf-8"))
    # `cargo test` leaves out a target whose feature is off.
    gated = {t["name"] for t in manifest.get("test", []) if t.get("required-features")}
    tests = LAUNCHER / "tests"
    names = {p.stem for p in tests.glob("*.rs")} | {p.parent.name for p in tests.glob("*/main.rs")}
    return ["--lib", "--doc", "public page", *sorted(names - gated)]


def commands(part: str) -> list[list[str]]:
    """Return the `cargo test` arguments of the part named PART/PARTS."""
    match = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", part)
    if match is None or int(match[1]) > int(match[2]):
        sys.exit(f"usage: windows_qa_launcher.py PART/PARTS, for example 1/3, not {part!r}")
    parts: list[list[str]] = [[] for _ in range(int(match[2]))]
    # The heaviest first, each into the part that has the least to do so far.
    for unit in sorted(units(), key=lambda name: (-WEIGHTS.get(name, 1), name)):
        min(parts, key=lambda mine: sum(WEIGHTS.get(name, 1) for name in mine)).append(unit)
    mine = parts[int(match[1]) - 1]
    targets: list[str] = ["--lib"] if "--lib" in mine else []
    for name in sorted(mine):
        if name not in ("--lib", "--doc", "public page"):
            targets += ["--test", name]
    result = [["-p", "ragon-launcher", *targets]] if targets else []
    # Cargo takes --doc only on its own.
    if "--doc" in mine:
        result.append(["-p", "ragon-launcher", "--doc"])
    if "public page" in mine:
        result += [list(command) for command in PUBLIC_PAGE]
    return result


def run(command: list[str]) -> tuple[int, list[int]]:
    """Run `cargo test` with these arguments; return its exit code and passed, failed, ignored."""
    argv = ["cargo", "test", "--release", "--no-fail-fast", *command]
    print("== " + " ".join(argv), flush=True)
    counts = [0, 0, 0]
    with subprocess.Popen(
        argv,
        cwd=os.environ.get("RAGON_EXPORT"),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
    ) as process:
        for line in process.stdout or ():
            print(line, end="", flush=True)
            found = RESULT.match(ANSI.sub("", line))
            if found:
                counts = [total + int(number) for total, number in zip(counts, found.groups())]
    return process.returncode, counts


def main(argv: list[str]) -> int:
    """Run the part named on the command line and end with its count."""
    part = argv[0] if len(argv) == 1 else ""
    total = [0, 0, 0]
    red: list[str] = []
    for command in commands(part):
        code, counts = run(command)
        total = [a + b for a, b in zip(total, counts)]
        # A filter that matches nothing ends green: the public page commands must each run a test.
        if code != 0:
            red.append(f"exit {code}: cargo test {' '.join(command)}")
        elif command in PUBLIC_PAGE and counts[0] + counts[1] == 0:
            red.append(f"no test ran: cargo test {' '.join(command)}")
    if total[0] + total[1] == 0:
        red.append("no test ran in this part")
    lines = [f"RED {one}" for one in red]
    lines.append(f"TOTAL {total[0]} passed, {total[1]} failed, {total[2]} ignored")
    print("\n".join(lines))
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as out:
            out.write(f"### Launcher tests on Windows, part {part}\n\n```\n")
            out.write("\n".join(lines) + "\n```\n")
    return 1 if red else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
