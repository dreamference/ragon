"""How the advisor reads processes on a Mac: `ps` runs for real here, `lsof` answers from its written form."""

import os
import signal
import subprocess
import sys
import time

import pytest

from dreamference.advisor.mac_processes import MacProcesses

CHILD = "import subprocess, sys; subprocess.run([sys.executable, '-c', 'import time; time.sleep(60)', '/a/link.key'])"
needs_ps = pytest.mark.skipif(sys.platform == "win32", reason="Windows has no ps")


def _lsof(*lines: str) -> MacProcesses:
    done = subprocess.CompletedProcess([], 0 if lines else 1, "".join(f"{n}\n" for n in lines), "")
    return MacProcesses(lambda *a, **k: done)


@needs_ps
def test_a_group_is_the_children_and_their_commands_without_the_leader() -> None:
    with subprocess.Popen([sys.executable, "-c", CHILD], start_new_session=True) as leader:
        try:
            deadline = time.monotonic() + 10
            while not (found := MacProcesses().group(leader.pid)) and time.monotonic() < deadline:
                time.sleep(0.05)
            assert len(found) == 1 and leader.pid not in found
            assert next(iter(found.values())).endswith("/a/link.key")
        finally:
            os.killpg(leader.pid, signal.SIGKILL)


@needs_ps
def test_a_process_that_only_waits_for_its_parent_has_ended() -> None:
    child = subprocess.Popen(["/bin/sh", "-c", "exit 3"])
    deadline = time.monotonic() + 10
    while not (ended := MacProcesses().ended(child.pid)) and time.monotonic() < deadline:
        time.sleep(0.05)
    assert ended
    assert child.wait() == 3
    assert not MacProcesses().ended(child.pid)


@pytest.mark.parametrize(
    ("lines", "serves"),
    [
        (("p7", "f9", "n*:7611", "TST=LISTEN", "TQR=0", "TQS=0"), True),
        (("p7", "f9", "n10.0.0.2:7611->10.0.0.1:50000", "TST=ESTABLISHED"), True),
        # It dials that port on the next machine; its own port is another one.
        (("p7", "f9", "n10.0.0.2:50000->10.0.0.3:7611", "TST=ESTABLISHED"), False),
        (("p7", "f9", "n10.0.0.2:7611->10.0.0.1:50000", "TST=CLOSE_WAIT"), False),
        (("p7", "f9", "n*:17611", "TST=LISTEN"), False),
        ((), False),
    ],
)
def test_only_the_processs_own_port_counts(lines: tuple[str, ...], serves: bool) -> None:
    assert _lsof(*lines).serves(7, 7611) is serves


def test_a_missing_tool_says_nothing() -> None:
    def missing(*_: object, **__: object) -> "subprocess.CompletedProcess[str]":
        raise FileNotFoundError

    processes = MacProcesses(missing)
    assert not processes.serves(7, 7611) and not processes.group(7) and not processes.ended(7)
