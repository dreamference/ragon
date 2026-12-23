"""Run the Rust tests of open bugs and expect each one to fail.

A Rust test written for an open bug is marked ``#[ignore = "bug #N"]``, so a plain ``cargo test``
leaves it out. This runner finds those tests under ``ragon-rs/`` and runs each one alone, in the
build's export of Codex (never in ``codex/``). A test that passes means the bug looks fixed and the
mark has to go; a test that did not run at all (compile error, no test matched) is an error too.
"""

import argparse
import os
import re
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Final, NamedTuple

REPO: Final[Path] = Path(__file__).resolve().parents[1]
DEFAULT_EXPORT: Final[Path] = Path.home() / ".cache/dreamference/ragon-codex/src/codex-rs"

MARK: Final[re.Pattern[str]] = re.compile(r'^\s*#\[ignore\s*=\s*"bug #(\d+)"\]')
# Any other way of writing a bug number into an ignore attribute: nothing would run such a test.
NEAR_MARK: Final[re.Pattern[str]] = re.compile(
    r'^(?!\s*//).*\bignore\s*=\s*"[^"]*\bbug\s*#', re.IGNORECASE
)
FUNCTION: Final[re.Pattern[str]] = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)"
)


class Mark(NamedTuple):
    """One marked Rust test: the bug number, the file relative to the repository and the function."""

    issue: int
    path: str
    name: str


class Run(NamedTuple):
    """The end of one cargo call: its exit status and its output, standard error included."""

    code: int
    output: str


Cargo = Callable[[list[str], Path, dict[str, str]], Run]


def rust_marks(path: str, text: str) -> tuple[list[Mark], list[str]]:
    """Find the bug marks of one Rust source.

    Args:
        path: The file, relative to the repository, with forward slashes.
        text: Its content.

    Returns:
        tuple[list[Mark], list[str]]: The marks, and one message per malformed mark.
    """
    marks: list[Mark] = []
    errors: list[str] = []
    waiting: list[int] = []
    for number, line in enumerate(text.splitlines(), 1):
        match = MARK.match(line)
        if match:
            waiting.append(int(match.group(1)))
        elif NEAR_MARK.match(line):
            errors.append(f'{path}:{number}: write the mark as #[ignore = "bug #N"]')
        function = FUNCTION.match(line)
        if function and waiting:
            marks += [Mark(issue, path, function.group(1)) for issue in waiting]
            waiting = []
    errors += [f"{path}: no function follows the mark of bug #{issue}" for issue in waiting]
    return marks, errors


def find_marks(repo: Path) -> tuple[list[Mark], list[str]]:
    """Find the bug marks of every Rust source under ``ragon-rs/``, build output left out."""
    marks: list[Mark] = []
    errors: list[str] = []
    for folder, folders, files in os.walk(repo / "ragon-rs"):
        folders[:] = sorted(
            name for name in folders if name not in ("target", "node_modules", "vendor")
        )
        for name in sorted(files):
            if name.endswith(".rs"):
                file = Path(folder, name)
                found, wrong = rust_marks(
                    file.relative_to(repo).as_posix(), file.read_text(encoding="utf-8")
                )
                marks += found
                errors += wrong
    return marks, errors


def cargo_call(
    repo: Path, export: Path, standalone_target: str | None, mark: Mark
) -> tuple[list[str], Path, dict]:
    """Say how to run the tests of the crate that holds a mark.

    Args:
        repo: The checkout.
        export: The ``codex-rs`` folder of the build's export; ``ragon-rs/`` is its ``ragon/``.
        standalone_target: ``CARGO_TARGET_DIR`` for a crate with its own workspace, or None to leave
            the environment's.
        mark: The marked test.

    Returns:
        tuple[list[str], Path, dict]: The cargo command up to its test filter, the folder to run it
        in and the environment.

    Raises:
        ValueError: The export is inside ``codex/``, or no crate holds the file.
    """
    if export.resolve().is_relative_to((repo / "codex").resolve()):
        raise ValueError("cargo never runs inside codex/: name the build's export")
    root = repo / "ragon-rs"
    crate = (repo / mark.path).parent
    while not (crate / "Cargo.toml").is_file():
        if crate == root:
            raise ValueError(f"{mark.path}: no crate holds this file")
        crate = crate.parent
    manifest = (crate / "Cargo.toml").read_text(encoding="utf-8")
    package = re.search(
        r'^\[package\][^\[]*?^name\s*=\s*"([^"]+)"', manifest, re.MULTILINE | re.DOTALL
    )
    if not package:
        raise ValueError(f"{mark.path}: the crate's manifest names no package")
    env = dict(os.environ)
    command = ["cargo", "test", "--release"]
    if re.search(r"^\[workspace\]", manifest, re.MULTILINE) and crate != root:
        command += [
            "--manifest-path",
            str(export / "ragon" / crate.relative_to(root) / "Cargo.toml"),
        ]
        if standalone_target:
            env["CARGO_TARGET_DIR"] = standalone_target
    else:
        command += ["-p", package.group(1)]
    parts = (repo / mark.path).relative_to(crate).parts
    if parts[0] == "tests" and len(parts) > 1:
        command += ["--test", Path(parts[1]).stem]
    return command, export, env


def full_names(listing: str, mark: Mark) -> list[str]:
    """Pick the marked test's full names out of ``--ignored --list`` output.

    ``--exact`` needs the module path. Where several ignored tests share the function's name, the
    file's own module path narrows them down.
    """
    names = [line[: -len(": test")] for line in listing.splitlines() if line.endswith(": test")]
    names = [name for name in names if name.split("::")[-1] == mark.name]
    if len(names) < 2:
        return names
    parts = list(Path(mark.path).with_suffix("").parts)
    if "src" not in parts:
        return names
    modules = [
        part for part in parts[parts.index("src") + 1 :] if part not in ("lib", "main", "mod")
    ]
    prefix = "".join(f"{part}::" for part in modules)
    return [name for name in names if name.startswith(prefix)] or names


def classify(run: Run, name: str) -> str:
    """Say what one ``-- --ignored --exact`` run showed about the test ``name``.

    Returns:
        str: ``failed`` (as expected for an open bug), ``passed``, or ``not run``.
    """
    results = re.findall(
        rf"^test {re.escape(name)}(?: - should panic)? \.\.\. (ok|FAILED)\b",
        run.output,
        re.MULTILINE,
    )
    if "FAILED" in results and run.code != 0:
        return "failed"
    if results and "FAILED" not in results and run.code == 0:
        return "passed"
    return "not run"


def run_cargo(command: list[str], folder: Path, env: dict[str, str]) -> Run:
    """Run cargo, with its standard error in the same stream as its output."""
    done = subprocess.run(
        command,
        cwd=folder,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
    )
    return Run(done.returncode, done.stdout)


def check(
    repo: Path, export: Path, standalone_target: str | None, mark: Mark, cargo: Cargo
) -> str | None:
    """Run one marked test.

    Returns:
        str | None: None when it failed, as an open bug's test must; otherwise what is wrong.
    """
    where = f"{mark.path}::{mark.name}"
    try:
        command, folder, env = cargo_call(repo, export, standalone_target, mark)
    except ValueError as error:
        return f"bug #{mark.issue}: {error}"
    listed = cargo([*command, mark.name, "--", "--ignored", "--list"], folder, env)
    names = full_names(listed.output, mark) if listed.code == 0 else []
    if len(names) != 1:
        why = "no test matched" if listed.code == 0 and not names else "cargo could not list it"
        if len(names) > 1:
            why = f"several tests are named alike: {', '.join(names)}"
        return f"bug #{mark.issue}: {where} did not run ({why})\n{_tail(listed.output)}"
    run = cargo([*command, names[0], "--", "--ignored", "--exact"], folder, env)
    outcome = classify(run, names[0])
    if outcome == "failed":
        return None
    if outcome == "passed":
        return f"bug #{mark.issue} looks fixed: remove the mark ({where}) and its line in tests/known_bugs.txt"
    return f"bug #{mark.issue}: {where} did not run\n{_tail(run.output)}"


def _tail(output: str) -> str:
    return "\n".join(output.splitlines()[-30:])


def main(argv: list[str] | None = None, repo: Path = REPO, cargo: Cargo = run_cargo) -> int:
    """Run every marked Rust test.

    Returns:
        int: 0 when every one failed or none is marked, else 1.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--export", type=Path, default=DEFAULT_EXPORT, help="codex-rs folder of the build's export"
    )
    parser.add_argument(
        "--standalone-target-dir", help="CARGO_TARGET_DIR for crates with their own workspace"
    )
    args = parser.parse_args(argv)
    marks, errors = find_marks(repo)
    for mark in marks:
        problem = check(repo, args.export, args.standalone_target_dir, mark, cargo)
        if problem:
            errors.append(problem)
        else:
            print(f"✅ bug #{mark.issue} still fails: {mark.path}::{mark.name}")
    for error in errors:
        print(f"❌ {error}")
    if not marks and not errors:
        print("No Rust test is marked for an open bug.")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
