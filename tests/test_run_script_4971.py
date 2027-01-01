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
        f"""if [ "$1" = - ]; then
    # The timeout fallback takes SECONDS and a command after the script on stdin.
    if [ "$#" -gt 2 ]; then exec {shlex.quote(sys.executable)} "$@"; fi
    mkdir -p "$2/source/codex-rs"
    : > "$2/cargo-env"
    exit
fi
{lines}""",
    )
    _program(
        tmp_path / "programs",
        "cargo",
        'while (( $# )); do if [ "$1" = --exact ]; then shift; break; fi; shift; done\n'
        'printf "test %s ... ok\\n" "$@"',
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


def test_runs_sharing_a_work_root_prepare_their_own_export(tmp_path):
    script = _checkout(tmp_path)
    prepared = tmp_path / "prepared"
    python = _program(
        tmp_path,
        "record-python",
        'printf "%s\\n" "$2" >> "$PREPARED"; exit 1',
    )
    work = tmp_path / "work"
    for _ in range(2):
        code, said = _run(script, PYTHON=python, WORK_DIR=work, PREPARED=prepared)
        assert code == 1
        assert _last(said).startswith("RUN-RESULT issue=4971 result=FAIL ")
    first, second = map(Path, prepared.read_text().splitlines())
    assert first.parent == second.parent == work
    assert first != second


def test_windows_rounds_do_not_require_the_unix_reset_fixture(tmp_path):
    script = _checkout(tmp_path)
    names = tmp_path / "filters"
    _program(tmp_path, "uname", "echo MINGW64_NT")
    python = _program(
        tmp_path,
        "proof-python",
        'if [ "$1" = - ]; then\n'
        f'  case "$2" in [0-9]*) exec {shlex.quote(sys.executable)} "$@";; esac\n'
        '  mkdir -p "$2/source/codex-rs"; : > "$2/cargo-env"\n'
        "fi",
    )
    _program(tmp_path, "cargo", 'printf "%s\\n" "$@" >> "$FILTERS"')
    code, _ = _run(
        script,
        PATH=f"{tmp_path}:{os.environ['PATH']}",
        PYTHON=python,
        FILTERS=names,
        ROUNDS=1,
        LOAD=0,
        LIMIT_S=10,
    )
    assert code == 1  # The stand-ins deliberately emit no passing receipts.
    filters = names.read_text()
    assert "an_expired_sign_in_handed_over_by_a_browser_is_renewed_for_a_cloud_task" in filters
    assert "an_answer_that_came_whole_counts_though_the_close_is_a_reset" not in filters


def test_windows_timeout_targets_the_started_process_tree():
    body = SCRIPT.read_text().split("<<'PY'\n")[-1].split("\nPY\n", 1)[0]
    fixture = """
import signal
import subprocess
import sys
from types import SimpleNamespace
from unittest.mock import Mock

sys.modules["os"] = SimpleNamespace(
    name="nt",
    killpg=Mock(side_effect=AssertionError("POSIX cleanup on Windows")),
)
child = Mock(pid=321)
child.wait.side_effect = [subprocess.TimeoutExpired("fixture", 1), 0]
subprocess.Popen = Mock(return_value=child)
subprocess.run = Mock()
script = sys.argv[1]
sys.argv = ["fixture", "1", "fixture-command"]
try:
    exec(script)
finally:
    subprocess.run.assert_called_once()
    assert subprocess.run.call_args.args[0] == ["taskkill", "/PID", "321", "/T", "/F"]
    child.kill.assert_called_once()
"""
    done = subprocess.run(
        [sys.executable, "-c", fixture, body],
        capture_output=True,
        text=True,
        check=False,
        timeout=10,
    )
    assert done.returncode == 124, done.stderr
