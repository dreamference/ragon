"""The reboots Ragon asked for, recorded on the node (specs/DREAMFERENCE_FLEET_MONITORING.md §5.7).

Before Ragon reboots a node (the OS update step of `ragon-admin node provision`, a `node reboot`,
`node shutdown` or an update restart) it leaves one record in
`~/.local/share/dreamference/node/reboots.json`: `{"expected": [{"at": <unix seconds>, "reason":
...}]}`. `ragon-node-monitor`'s power probe (`ragon-rs/node-monitor/src/power.rs`) reads it: a boot
id that changed with a record up to fifteen minutes before the boot is a restart Ragon asked for; any other
change is "unexpected" (amber). One small writer (`record`, and `remote_line` for a node reached
over ssh), `discard` for a restart that was refused, and one reader (`expected`). Every writer holds
the lock on `reboots.lock` beside it from its read to its write.
"""

import contextlib
import json
import os
import shlex
import tempfile
import time
from pathlib import Path
from typing import ClassVar, Final

from dreamference.config.file_lock import FileLock

REASONS: Final[tuple[str, ...]] = ("reboot", "shutdown", "update")
KEEP_SECONDS: Final[int] = 7 * 24 * 3600
KEEP_RECORDS: Final[int] = 20
# In the file: a request that is refused takes its record back, so what it pushed out must still be there.
KEEP_IN_FILE: Final[int] = 2 * KEEP_RECORDS
# What `record` does, for a node that may not have Ragon yet: the path, the lock's name, the reason, and the
# limits come as arguments.
REMOTE_PROGRAM: Final[str] = """\
import fcntl, json, os, sys, tempfile, time
path = os.path.join(os.path.expanduser("~"), sys.argv[1])
folder = os.path.dirname(path)
wait, keep_seconds, keep = map(int, sys.argv[4:7])
os.makedirs(folder, exist_ok=True)
lock = open(os.path.join(folder, sys.argv[2]), "a")
until = time.monotonic() + wait
while True:
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        break
    except BlockingIOError:
        if time.monotonic() >= until:
            sys.exit("the record of expected reboots stayed locked")
        time.sleep(0.05)
now = int(time.time())
try:
    with open(path, encoding="utf-8") as old:
        entries = json.load(old)["expected"]
except (FileNotFoundError, ValueError, KeyError, TypeError):
    entries = []
entries = [
    e for e in (entries if isinstance(entries, list) else [])
    if isinstance(e, dict) and isinstance(e.get("at"), int) and e["at"] >= now - keep_seconds
]
entries.append({"at": now, "reason": sys.argv[3]})
handle, temporary = tempfile.mkstemp(dir=folder, prefix=".reboots-")
with os.fdopen(handle, "w", encoding="utf-8") as out:
    json.dump({"expected": entries[-keep:]}, out)
os.replace(temporary, path)
"""
RELATIVE_PATH: Final[str] = ".local/share/dreamference/node/reboots.json"
LOCK_NAME: Final[str] = "reboots.lock"


class NodeRebootRecord:
    """Writes and reads the node's record of reboots it was asked for."""

    # How long the remote line waits for another writer; the provisioner gives it 30 s in all.
    REMOTE_WAIT_SECONDS: ClassVar[int] = 10

    @classmethod
    def path(cls, home: Path | None = None) -> Path:
        """The record file under `home` (the user's home by default)."""
        return (home or Path.home()) / RELATIVE_PATH

    @classmethod
    def expected(cls, home: Path | None = None, now: float | None = None) -> list[dict]:
        """The recorded reboots, oldest first; a missing or unreadable file has none.

        Args:
            home: The home directory to look under.
            now: The clock; records older than a week are dropped.

        Returns:
            list[dict]: Entries with an integer `at` and a `reason`, the last `KEEP_RECORDS`.
        """
        try:
            return cls._entries(home, now)[-KEEP_RECORDS:]
        except OSError:
            return []

    @classmethod
    def _entries(cls, home: Path | None, now: float | None = None) -> list[dict]:
        """What is in the file; a missing or damaged one has none.

        Raises:
            OSError: The file is there and cannot be read, so a writer must not take it for empty.
        """
        cutoff = (time.time() if now is None else now) - KEEP_SECONDS
        try:
            data = json.loads(cls.path(home).read_text(encoding="utf-8"))
            entries = data["expected"]
        except (FileNotFoundError, ValueError, KeyError, TypeError):
            return []
        if not isinstance(entries, list):
            return []
        return [
            e
            for e in entries
            if isinstance(e, dict) and isinstance(e.get("at"), int) and e["at"] >= cutoff
        ]

    @classmethod
    def record(cls, reason: str, home: Path | None = None, now: float | None = None) -> Path:
        """Records that Ragon is about to restart this node.

        Args:
            reason: One of `REASONS`.
            home: The home directory to write under.
            now: The clock.

        Returns:
            Path: The record file.

        Raises:
            ValueError: If the reason is not one of `REASONS`.
            OSError: The file cannot be read or written.
        """
        if reason not in REASONS:
            raise ValueError(f"unknown reboot reason {reason!r}")
        at = int(time.time() if now is None else now)
        with cls._locked(home):
            return cls._write([*cls._entries(home, at), {"at": at, "reason": reason}], home)

    @classmethod
    def discard(cls, reason: str, at: int, home: Path | None = None) -> None:
        """Takes back one record of a restart that was refused, so it explains no later one.

        Args:
            reason: The reason it was recorded with.
            at: The time it was recorded with.
            home: The home directory to write under.

        Raises:
            OSError: The file cannot be read or written, so the record may still be there.
        """
        with cls._locked(home):
            entries = cls._entries(home)
            for index, entry in enumerate(entries):
                if entry["at"] == at and entry.get("reason") == reason:
                    cls._write(entries[:index] + entries[index + 1 :], home)
                    return

    @classmethod
    def _locked(cls, home: Path | None) -> contextlib.AbstractContextManager[None]:
        folder = cls.path(home).parent
        folder.mkdir(parents=True, exist_ok=True)
        return FileLock.holding(folder / LOCK_NAME)

    @classmethod
    def _write(cls, entries: list[dict], home: Path | None) -> Path:
        target = cls.path(home)
        handle, temporary = tempfile.mkstemp(dir=target.parent, prefix=".reboots-")
        with os.fdopen(handle, "w", encoding="utf-8") as out:
            json.dump({"expected": entries[-KEEP_IN_FILE:]}, out)
        Path(temporary).replace(target)
        return target

    @classmethod
    def remote_line(cls, reason: str) -> str:
        """The shell line that records a reboot on a node reached over ssh, as `record` does here.

        It fails and leaves the file as it is when another writer keeps the lock or the file cannot be read.

        Args:
            reason: One of `REASONS`.

        Returns:
            str: A POSIX shell line for `FleetSession.run`.

        Raises:
            ValueError: If the reason is not one of `REASONS`.
        """
        if reason not in REASONS:
            raise ValueError(f"unknown reboot reason {reason!r}")
        arguments = [
            RELATIVE_PATH,
            LOCK_NAME,
            reason,
            str(cls.REMOTE_WAIT_SECONDS),
            str(KEEP_SECONDS),
            str(KEEP_IN_FILE),
        ]
        return shlex.join(["python3", "-c", REMOTE_PROGRAM, *arguments])
