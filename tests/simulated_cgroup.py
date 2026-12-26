"""A container's cgroup v2 folder with simulated processes, for tests of the memory guard.

No process exists behind the numbers, and no signal leaves the test.
"""

import os
import signal

import pytest

from dreamference.vllm_server import psi_watchdog


class SimulatedCgroup:
    """Stands in for the kernel: kill(2) by number, and `cgroup.kill` for the whole folder.

    Attributes:
        owner: Whose process each number is now: "container" or "stranger".
        ended: Whose processes were killed, in order.
        before_signal: Called once before the first SIGKILL to a number, as anything may happen then.
        held: While true, killed processes stay in the cgroup, as those with much memory do.
        kills: How often the whole cgroup was killed.
    """

    def __init__(self, monkeypatch: pytest.MonkeyPatch, folder, pids=(4242, 4243)):
        self.folder = folder
        self.owner = dict.fromkeys(pids, "container")
        self.ended: list[str] = []
        self.before_signal = lambda: None
        self.held = False
        self.kills = 0
        self._kill_files: set[int] = set()
        self._os = {name: getattr(os, name) for name in ("open", "write", "close", "kill")}
        folder.mkdir(parents=True)
        (folder / "cgroup.kill").touch()
        self.update()
        for name in self._os:
            monkeypatch.setattr(psi_watchdog.os, name, getattr(self, f"_{name}"))

    def update(self) -> None:
        """Writes what the kernel would show now."""
        listed = [pid for pid, owner in self.owner.items() if owner == "container"]
        (self.folder / "cgroup.procs").write_text("".join(f"{pid}\n" for pid in listed))
        (self.folder / "cgroup.events").write_text(f"populated {int(bool(listed))}\nfrozen 0\n")

    def start(self, pids) -> None:
        """The container runs again, as after a restart."""
        self.owner.update(dict.fromkeys(pids, "container"))
        self.update()

    def let_go(self) -> None:
        """The killed processes are gone."""
        self.held = False
        self._end([pid for pid, owner in self.owner.items() if owner == "container"])

    def _end(self, pids) -> None:
        self.ended += [self.owner[pid] for pid in pids]
        if not self.held:
            for pid in pids:
                del self.owner[pid]
            self.update()

    def _kill(self, pid, sig):
        if sig != signal.SIGKILL:
            if pid in self.owner:
                return
            raise ProcessLookupError(3, "No such process")
        change, self.before_signal = self.before_signal, lambda: None
        change()
        if pid not in self.owner:
            raise ProcessLookupError(3, "No such process")
        self._end([pid])

    def _open(self, path, flags, *args, **kwargs):
        fd = self._os["open"](path, flags, *args, **kwargs)
        if os.fspath(path) == str(self.folder / "cgroup.kill"):
            self._kill_files.add(fd)
        return fd

    def _close(self, fd):
        self._kill_files.discard(fd)
        self._os["close"](fd)

    def _write(self, fd, data):
        if fd in self._kill_files:
            assert data == b"1", data
            self.kills += 1
            self._end([pid for pid, owner in self.owner.items() if owner == "container"])
        return self._os["write"](fd, data)
