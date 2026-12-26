"""Finds the memory watchdog's own threads, which `threading` does not list, and makes its record."""

import sys
import weakref
from pathlib import Path

from dreamference.vllm_server.unwaited_thread import UnwaitedThread

# Every watchdog thread started in this process. A thread whose OS thread has not yet entered
# `_run` has no frame to find, so the frames alone would miss it.
_started: "weakref.WeakSet[UnwaitedThread]" = weakref.WeakSet()
_real_start = UnwaitedThread.start


def _recording_start(self):
    _started.add(self)
    _real_start(self)


UnwaitedThread.start = _recording_start


def _owner(frame):
    """The UnwaitedThread whose function this stack belongs to, or None."""
    while frame is not None:
        if frame.f_code.co_qualname == "UnwaitedThread._run":
            return frame.f_locals.get("self")
        frame = frame.f_back
    return None


def current():
    """The watchdog thread that calls this; None on any other thread."""
    return _owner(sys._getframe())


def current_name():
    """The name of the watchdog thread that calls this; None on any other thread."""
    owner = current()
    return owner and owner.name


def running():
    """Every watchdog thread of this process that has begun and not ended."""
    owners = [_owner(frame) for frame in sys._current_frames().values()]
    owners += list(_started)
    return {owner for owner in owners if owner is not None and owner.is_alive()}


def write_record(container_id: str, name: str, home: Path | None = None) -> Path:
    """What a server start leaves behind: the ID that Docker's client wrote for `--cidfile`."""
    record = (home or Path.home()) / ".local/state/ragon/containers" / f"{name}.cid"
    record.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    record.write_text(container_id)
    return record
