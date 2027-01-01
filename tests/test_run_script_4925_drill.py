"""runs/4925.sh: its drill counts a run only when its test ran, and every run ends with its receipt."""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "runs" / "4925.sh"
LOCK = "a_service_holds_its_lock_while_it_runs"
GREEN = f"test {LOCK} ... ok"
FAILED = "RUN-RESULT issue=4925 result=FAIL "


def _drill(tmp_path: Path, crate: str) -> subprocess.CompletedProcess[str]:
    """Run the script's own `drill` with `crate` in the place of cargo."""
    drill = re.search(r"^drill\(\) \{\n.*?^\}\n", SCRIPT.read_text(), re.M | re.S)
    assert drill
    text = f"lock={LOCK}\nwork={tmp_path}\ncrate() {{\n{crate}\n}}\n{drill[0]}drill\n"
    return subprocess.run(["bash", "-c", text], capture_output=True, text=True, check=False)


def test_twenty_green_runs_pass(tmp_path):
    done = _drill(tmp_path, f'echo "{GREEN}"')
    assert done.returncode == 0, done.stdout
    assert done.stdout.count(GREEN) == 20


@pytest.mark.parametrize(
    "crate",
    [
        # The filter matches nothing: cargo ends with 0 all the same.
        'echo "running 0 tests"',
        # It matched once and never again.
        f'[ -e "$work/ran" ] && return; touch "$work/ran"; echo "{GREEN}"',
        f'echo "test {LOCK} ... ignored"',
    ],
)
def test_a_run_without_its_test_fails_the_drill(tmp_path, crate):
    done = _drill(tmp_path, crate)
    assert done.returncode != 0
    assert "of 20" in done.stdout


def test_a_failed_run_fails_the_drill(tmp_path):
    done = _drill(tmp_path, f'echo "test {LOCK} ... FAILED"; return 101')
    assert done.returncode != 0


def _run(script: Path, *args: object, **env: object) -> tuple[int, str]:
    settings = {**os.environ, **{name: str(value) for name, value in env.items()}}
    done = subprocess.run(
        ["bash", script, *map(str, args)],
        capture_output=True,
        text=True,
        check=False,
        env=settings,
        timeout=300,
    )
    return done.returncode, done.stdout


def _last(said: str) -> str:
    return (said.splitlines() or [""])[-1]


def _program(folder: Path, name: str, text: str) -> Path:
    folder.mkdir(exist_ok=True)
    program = folder / name
    program.write_text(f"#!/bin/bash\n{text}\n")
    program.chmod(0o755)
    return program


def _checkout(tmp_path: Path) -> Path:
    """A repository that holds the script and what it copies; returns the script there."""
    root = tmp_path / "checkout"
    for name in ("update-rollback", "watchdog"):
        (root / "ragon-rs" / name).mkdir(parents=True)
        (root / "ragon-rs" / name / "kept").write_text("")
    (root / "ragon-rs" / "Cargo.toml").write_text("")
    (root / "runs").mkdir()
    shutil.copy(SCRIPT, root / "runs")
    who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.hooksPath="]
    for args in (["init", "-q"], ["add", "."], [*who, "commit", "-qm", "x"]):
        subprocess.run(["git", "-C", root, *args], check=True, capture_output=True)
    return root / "runs" / SCRIPT.name


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-ins are shell scripts")
def test_a_run_that_cannot_begin_still_gives_its_receipt(tmp_path):
    (tmp_path / "runs").mkdir()
    script = shutil.copy(SCRIPT, tmp_path / "runs")  # in no repository
    code, said = _run(Path(script), GIT_CEILING_DIRECTORIES=tmp_path)
    assert code == 1
    assert _last(said).startswith(FAILED), said


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-ins are shell scripts")
def test_a_run_on_windows_needs_the_setup_test_of_the_launcher_too(tmp_path):
    """#4195 is a test of the launcher: the crates alone are no PASS there either."""
    script = _checkout(tmp_path)
    programs = tmp_path / "programs"
    _program(programs, "uname", '[ "$1" = -m ] && echo x86_64 || echo MINGW64_NT')
    _program(programs, "net", "exit 0")  # an administrator
    _program(programs, "cygpath", 'echo "$2"')
    _program(programs, "cmd", '[ "$2" = mklink ] && ln -s "$5" "$4" || rm -r "$3"')
    green = (
        "a_resumed_rollback_whose_hold_is_refused_brings_the_installed_version_back",
        "stopping::tests::a_start_during_the_undo_starts_the_old_program",
        "a_service_holds_its_lock_while_it_runs",
    )
    _program(programs, "cargo", "\n".join(f'echo "test {name} ... ok"' for name in green))
    codex = tmp_path / "codex"
    codex.mkdir()
    (codex / "source").write_text("")
    code, said = _run(
        script,
        PATH=f"{programs}:{os.environ['PATH']}",
        PARTS="crates",
        CODEX=codex,
        WORK=tmp_path / "work",
    )
    assert "#2028 the lock of a running service, 20 times: 1 tests" in said
    assert "FAIL the part launcher did not run" in said
    assert code == 1
    assert _last(said).startswith(FAILED)
    assert (codex / "source").exists(), "the clean-up followed the link to the submodule"
