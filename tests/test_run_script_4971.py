"""runs/4971.sh: every round keeps its limit, and only the rounds of the run itself are counted."""

import os
import shlex
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "runs" / "4971.sh"
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-ins are shell scripts")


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
    (root / "runs").mkdir(parents=True)
    shutil.copy(SCRIPT, root / "runs")
    who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.hooksPath="]
    for args in (["init", "-q"], ["add", "."], [*who, "commit", "-qm", "x"]):
        subprocess.run(["git", "-C", root, *args], check=True, capture_output=True)
    return root / "runs" / SCRIPT.name


def test_a_round_keeps_its_limit_where_there_is_no_gnu_timeout(tmp_path):
    text = SCRIPT.read_text()
    limited = text[text.index("limited() {") : text.index("export -f tests")]
    for name in ("bash", "sleep", "grep"):
        found = shutil.which(name)
        assert found
        (tmp_path / name).symlink_to(found)
    started = time.monotonic()
    done = subprocess.run(
        ["bash", "-c", f'{limited}\nlimited 1 bash -c "sleep 20 & sleep 20"; echo "exit $?"'],
        capture_output=True,
        text=True,
        check=False,
        env={"PATH": str(tmp_path), "python": sys.executable},
    )
    # The output ends only when both sleepers have ended: they hold it open.
    assert time.monotonic() - started < 10, "nothing ended the command"
    assert done.stdout == "exit 124\n", done.stderr
    for code in (0, 3):
        ran = f"{limited}\nlimited 20 bash -c 'exit {code}'"
        env = {"PATH": str(tmp_path), "python": sys.executable}
        assert subprocess.run(["bash", "-c", ran], check=False, env=env).returncode == code


def test_a_run_counts_the_rounds_of_its_own_run_only(tmp_path):
    script = _checkout(tmp_path)
    text = script.read_text()
    names = {
        kind: [
            shlex.split(line)[0]
            for line in text.split(f"{kind}_names=(\n")[1].split("\n)")[0].splitlines()
        ]
        for kind in ("python", "rust")
    }
    lines = "\n".join(f"echo {shlex.quote(f'PASSED {name}')}" for name in names["python"])
    python = _program(
        tmp_path / "programs",
        "python",
        f'if [ "$1" = - ]; then mkdir -p "$2/source/codex-rs"; : > "$2/cargo-env"; exit; fi\n{lines}',
    )
    _program(
        tmp_path / "programs",
        "cargo",
        "\n".join(f"echo {shlex.quote(f'test {name} ... ok')}" for name in names["rust"]),
    )
    work = tmp_path / "work"
    for rounds in (3, 1):  # the second run finds what the first one kept
        code, said = _run(
            script,
            PATH=f"{python.parent}:{os.environ['PATH']}",
            PYTHON=python,
            WORK_DIR=work,
            ROUNDS=rounds,
            LOAD=1,
            LIMIT_S=60,
        )
        assert code == 0, said
        assert _last(said).startswith("RUN-RESULT issue=4971 result=PASS "), said
