"""Reads processes and their sockets on a Mac, which has no /proc."""

import subprocess
from collections.abc import Callable
from typing import Final

MACOS: Final = "darwin"
ZOMBIE: Final = "Z"
TIMEOUT_S: Final = 10
PS: Final = "/bin/ps"
LSOF: Final = "/usr/sbin/lsof"


class MacProcesses:
    """What `ps` and `lsof` say; a tool that fails or does not end says nothing."""

    def __init__(self, run: Callable[..., "subprocess.CompletedProcess[str]"] = subprocess.run):
        """Binds `subprocess.run`, replaceable."""
        self._run = run

    def _lines(self, *argv: str) -> list[str]:
        try:
            done = self._run(
                argv, capture_output=True, text=True, timeout=TIMEOUT_S, check=False
            )  # fmt: skip
        except (OSError, subprocess.SubprocessError):
            return []
        return (done.stdout or "").splitlines()

    def ended(self, pid: int) -> bool:
        """Whether the process ended and only waits for its parent to read the exit code."""
        return any(
            line.startswith(ZOMBIE) for line in self._lines(PS, "-o", "stat=", "-p", f"{pid}")
        )

    def group(self, leader: int) -> dict[int, str]:
        """The running processes of the group `leader` started, without itself, and their commands."""
        found = {}
        for line in self._lines(PS, "-axww", "-o", "pid=,pgid=,stat=,args="):
            pid, group, state, *command = line.split(None, 3)
            if int(group) == leader != int(pid) and not state.startswith(ZOMBIE):
                found[int(pid)] = "".join(command)
        return found

    def serves(self, pid: int, port: int) -> bool:
        """Whether the process itself listens on local port `port` or holds a connection there."""
        name = ""
        for line in self._lines(LSOF, "-nP", "-a", "-p", f"{pid}", f"-iTCP:{port}", "-FnT"):
            if line.startswith("n"):  # the name of a socket comes before its state
                name = line[1:].partition("->")[0]
            elif line in ("TST=LISTEN", "TST=ESTABLISHED") and name.endswith(f":{port}"):
                return True
        return False
