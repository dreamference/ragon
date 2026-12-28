"""What a night task from another machine is started with, and what its sandbox gives it."""

import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Final, NoReturn

import pytest

from dreamference.night_shift import NightShiftSettings, night_shift_task_run
from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
from dreamference.node.node_job import NodeJob
from dreamference.node.service_key import KEY_VARIABLE, ServiceKey
from tests.test_node_job_unit_and_airgap import _require_bwrap_netns

# Never a real one: each test has a home of its own, and this is the only key in it.
MADE_UP: Final[str] = "sk-ragon-made-up-0123456789"
OUTSIDE_NAME: Final[str] = "RAGON_TEST_OUTSIDE"
# A stand-in agent that says what it sees from inside the sandbox, then waits to be looked at. Only
# the shell, since the sandbox hides a Python that is installed in the home folder.
LOOKS_AROUND: Final[str] = f"""#!/bin/sh
processes=0 shown=0
for line in /proc/[0-9]*/cmdline; do
    processes=$((processes + 1))
    case "$(tr '\\0' ' ' <"$line")" in *"${KEY_VARIABLE}"*) shown=$((shown + 1)) ;; esac
done
# Into a file first: the shell reads a `$(...)` through a pipe of its own.
ls -l /proc/$$/fd >descriptors
handed=$(grep -c -e 'pipe:' -e 'memfd:' descriptors)
[ "$processes" -ge 2 ] && several=yes || several=no
echo "key=${KEY_VARIABLE} outside=${{{OUTSIDE_NAME}-unset}} several=$several" >seen.part
echo "shown=$shown handed=$handed" >>seen.part
mv seen.part seen
tries=0
while [ ! -e looked ] && [ "$tries" -lt 600 ]; do
    tries=$((tries + 1))
    sleep 0.05
done
"""


# A key too large to sit in a pipe nobody reads yet, and still small enough for one argument of a
# program (32 pages). In a process of its own, so that a start that hangs can be ended. It says
# only yes or no: never the key.
LARGE_KEY: Final[str] = f"""
import fcntl, hashlib, os, subprocess, sys
from pathlib import Path
from dreamference.node.node_job import NodeJob

reading, writing = os.pipe()
key = "k" * (fcntl.fcntl(writing, fcntl.F_GETPIPE_SZ) + 4096)
os.close(reading)
os.close(writing)
descriptors = []
argv = NodeJob.sandbox_command(
    Path(sys.argv[1]),
    ["sh", "-c", 'printf %s "${KEY_VARIABLE}" | sha256sum'],
    True,
    "j",
    environment={{"{KEY_VARIABLE}": key}},
    descriptors=descriptors,
)
print("small=", len(key) < 32 * os.sysconf("SC_PAGE_SIZE"))
print("in_arguments=", any(key in word for word in argv))
if sys.argv[2] == "start":
    ran = subprocess.run(argv, pass_fds=descriptors, capture_output=True, timeout=30)
    got = ran.stdout.decode().split()[:1]
    print("delivered=", got == [hashlib.sha256(key.encode()).hexdigest()])
else:
    with os.fdopen(descriptors[0], "rb") as handed:
        block = handed.read()
    wanted = "\\0".join(["--setenv", "{KEY_VARIABLE}", key, ""]).encode()
    print("delivered=", block == wanted)
"""


class NotStartedError(Exception):
    """The process a test only wanted to see the start of."""


@pytest.fixture
def remote_run(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> NightShiftTaskRun:
    """One attempt at a task from another machine, on a node with a service key."""
    monkeypatch.setattr(NightShiftTaskRun, "USE_SCOPE", False)
    monkeypatch.delenv(KEY_VARIABLE, raising=False)
    ServiceKey.write(MADE_UP)
    ragon = tmp_path / "bin" / "ragon"
    ragon.parent.mkdir()
    ragon.write_text(LOOKS_AROUND, encoding="utf-8")
    ragon.chmod(0o755)
    task = {
        "id": "20261228-1700-aa5",
        "repo": str(tmp_path / "repo"),
        "base": "a" * 40,
        "task": "x",
        "remote": {"sender": "1111", "sender_name": "spark-1"},
    }
    night = tmp_path / "night"
    run = NightShiftTaskRun(night, task, NightShiftSettings({}), str(ragon), time.time() + 60)
    run.worktree.mkdir(parents=True)
    return run


@pytest.mark.skipif(sys.platform != "linux", reason="bubblewrap is Linux only")
def test_the_command_line_of_a_remote_task(
    remote_run: NightShiftTaskRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The whole command line, with only the start of the process replaced."""
    monkeypatch.setattr(remote_run, "USE_SCOPE", True)
    started: list[tuple[list[str], tuple[int, ...], list[bytes]]] = []

    def popen(argv: list[str], *, pass_fds: tuple[int, ...] = (), **_named: Any) -> NoReturn:
        started.append((argv, pass_fds, [os.read(number, 65536) for number in pass_fds]))
        raise NotStartedError

    monkeypatch.setattr(night_shift_task_run.subprocess, "Popen", popen)
    for resume in (False, True):  # each start has a file of its own
        with pytest.raises(NotStartedError):
            remote_run._exec("Add hello.txt", resume=resume)
        argv, descriptors, given = started[-1]
        assert argv[0] == "systemd-run"
        assert "bwrap" in [Path(word).name for word in argv]
        assert sum(MADE_UP in word for word in argv) == 0
        assert given == [f"--setenv\0{KEY_VARIABLE}\0{MADE_UP}\0".encode()]
        assert argv.index("--clearenv") < argv.index("--args") < argv.index("--chdir")
        assert argv[argv.index("--args") + 1] == str(descriptors[0])
        with pytest.raises(OSError, match="descriptor"):
            os.fstat(descriptors[0])


def test_the_sandbox_command_takes_a_key_only_with_a_descriptor(tmp_path: Path) -> None:
    def refused(key: str, descriptors: list[int] | None) -> str:
        with pytest.raises(ValueError, match=KEY_VARIABLE) as why:
            NodeJob.sandbox_command(
                tmp_path,
                ["true"],
                True,
                "j",
                environment={KEY_VARIABLE: key},
                descriptors=descriptors,
            )
        return str(why.value)

    assert MADE_UP not in refused(MADE_UP, None)
    # One that would end early there, and go on as an option of the sandbox.
    descriptors: list[int] = []
    for broken in (f"{MADE_UP}\0--bind", f"{MADE_UP}\n"):
        assert MADE_UP not in refused(broken, descriptors)
    assert descriptors == []


def test_a_remote_task_in_the_real_sandbox(
    remote_run: NightShiftTaskRun, monkeypatch: pytest.MonkeyPatch
) -> None:
    _require_bwrap_netns()
    monkeypatch.setenv(OUTSIDE_NAME, "x")
    ended: list[str] = []
    night = threading.Thread(target=lambda: ended.append(remote_run._exec("Add", resume=False)))
    night.start()
    seen = remote_run.worktree / "seen"
    sandboxes = shown = 0
    try:
        while night.is_alive() and not seen.exists():
            time.sleep(0.05)
        for path in Path("/proc").glob("[0-9]*/cmdline"):
            try:
                line = path.read_bytes()
            except OSError:  # it ended meanwhile
                continue
            # Counted, never printed: these are the arguments of everything on the machine.
            program = Path(os.fsdecode(line.split(b"\0")[0])).name
            sandboxes += program == "bwrap" and str(remote_run.worktree).encode() in line
            shown += MADE_UP.encode() in line
    finally:
        (remote_run.worktree / "looked").touch()
        night.join()
    assert ended == ["ok"], remote_run.log_path.read_text(encoding="utf-8")
    assert sandboxes >= 1, "the sandbox was there to be seen"
    assert seen.read_text(encoding="utf-8") == (
        f"key={MADE_UP} outside=unset several=yes\nshown=0 handed=0\n"
    )
    assert shown == 0


@pytest.mark.skipif(sys.platform != "linux", reason="bubblewrap is Linux only")
@pytest.mark.parametrize("how", ["read", "start"])
def test_a_key_larger_than_a_pipe(tmp_path: Path, how: str) -> None:
    if how == "start":
        _require_bwrap_netns()
    child = subprocess.run(
        [sys.executable, "-c", LARGE_KEY, str(tmp_path), how],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        text=True,
        timeout=60,
    )
    wanted = "small= True\nin_arguments= False\ndelivered= True\n"
    assert child.stdout == wanted, child.stderr[-2000:]


@pytest.mark.skipif(sys.platform != "linux", reason="bubblewrap is Linux only")
def test_a_key_that_cannot_be_handed_over_leaves_nothing_open(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def fails(*_given: Any) -> NoReturn:
        raise OSError("no room")

    descriptors: list[int] = []
    before = {entry.name for entry in Path("/proc/self/fd").iterdir()}
    monkeypatch.setattr(os, "lseek", fails)
    with pytest.raises(OSError, match="no room"):
        NodeJob.sandbox_command(
            tmp_path,
            ["true"],
            True,
            "j",
            environment={KEY_VARIABLE: MADE_UP},
            descriptors=descriptors,
        )
    monkeypatch.undo()
    assert descriptors == []
    assert {entry.name for entry in Path("/proc/self/fd").iterdir()} == before


def test_a_python_without_memory_files_refuses_the_key(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delattr(os, "memfd_create", raising=False)
    descriptors: list[int] = []
    with pytest.raises(ValueError, match=KEY_VARIABLE) as why:
        NodeJob.sandbox_command(
            tmp_path,
            ["true"],
            True,
            "j",
            environment={KEY_VARIABLE: MADE_UP},
            descriptors=descriptors,
        )
    assert MADE_UP not in str(why.value)
    assert descriptors == []
