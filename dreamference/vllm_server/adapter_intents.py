"""One start of a port at a time, and what it is about to do to its gate's list, on record.

A start patches files, removes the port's engine, writes its own list and runs its own engine. The
file `adapters-<port>.json.start` beside the list is its own for all of that:

- Its lock says that a start runs on this port. The start holds it from before it changes the first
  file until it has its engine or has given up, and a second start waits for it or ends. The system
  ends the lock with the process, so a start that was killed keeps nobody away.
- What it holds are the stamps of the lists in question, one to a line: the one the start found, and
  its own, written down before that is put in place. They are there from before the old engine is
  removed until the start has its engine, or has none and has withdrawn the list. A list with
  another stamp is not in question.

A start cut off in between leaves a list whose engine never came or is gone. A file that names lists
and that nobody holds tells whoever comes next that this may be so; one that names none is only
removed. A start that ends well leaves no file.

The start's lock is taken before the lock of its list, never while that one is held. What the file
holds is written, asked for and removed under the lock of the list. Whether a list goes depends on
the engine, which only Docker knows (`AdapterServing.settle`).
"""

import json
import os
import time
from collections.abc import Callable
from contextlib import suppress
from pathlib import Path
from typing import IO, Final

from dreamference.config.file_lock import FileLock
from dreamference.vllm_server.adapter_generations import LOCK_POLL_S, AdapterGenerations
from dreamference.vllm_server.adapter_lists import NOT_KNOWN, Stamp

SUFFIX: Final[str] = ".start"
# How often a start opens the file again when the start before it has just removed it.
REMOVED_MAX: Final[int] = 100


class AdapterIntents:
    """Takes, reads and removes the start file of a port."""

    @staticmethod
    def path_for(listed: Path) -> Path:
        """The intent that belongs to a gate's list."""
        return listed.with_name(f"{listed.name}{SUFFIX}")

    @classmethod
    def hold(cls, listed: Path, wait_s: float, waiting: Callable[[], None]) -> IO[str]:
        """Takes a port for one start. What a start that broke off left on record is kept.

        Not under the lock of the list: this may wait.

        Args:
            listed: The gate's list.
            wait_s: How long another start may keep the port; 0 asks once.
            waiting: Called once when another start has it.

        Returns:
            IO[str]: The file, the start's while it is open.

        Raises:
            BlockingIOError: Another start still has the port.
            OSError: The file cannot be opened or locked.
        """
        path = cls.path_for(listed)
        path.parent.mkdir(parents=True, exist_ok=True)
        until = time.monotonic() + wait_s
        told = False
        for _ in range(REMOVED_MAX):
            while (intent := cls._free(path)) is None:
                if time.monotonic() >= until:
                    raise BlockingIOError(f"{path} stayed locked")
                if not told:
                    waiting()
                    told = True
                time.sleep(LOCK_POLL_S)
            try:
                if cls._is_at(intent, path):
                    cls._keep_first_byte(intent)
                    return intent
            except BaseException:
                intent.close()
                raise
            # The start before this one removed it between the opening and the lock.
            intent.close()
        raise OSError(f"{path} was removed again and again")

    @classmethod
    def _free(cls, path: Path) -> IO[str] | None:
        """The start file, locked; None while another start holds it."""
        try:
            return cls._held(path, "a+")
        except BlockingIOError:
            return None

    @staticmethod
    def _is_at(intent: IO[str], path: Path) -> bool:
        """Whether the open file is still the one with that name."""
        try:
            return os.path.samestat(os.fstat(intent.fileno()), path.stat())
        except FileNotFoundError:
            return False

    @classmethod
    def _keep_first_byte(cls, intent: IO[str]) -> None:
        """Has a line that names nothing under the lock, which on Windows is the first byte's."""
        with suppress(OSError):
            if not cls.text(intent):
                intent.write("\n")
                intent.flush()

    @classmethod
    def left(cls, listed: Path) -> IO[str] | None:
        """The intent of a start that broke off.

        Args:
            listed: The gate's list.

        Returns:
            IO[str] | None: None when there is none, or when its start still runs.

        Raises:
            OSError: It cannot be opened.
        """
        try:
            return cls._held(cls.path_for(listed), "r+")
        except (FileNotFoundError, BlockingIOError):
            return None

    @staticmethod
    def _held(path: Path, mode: str) -> IO[str]:
        """Opens an intent and locks it, or raises. Bytes that are no text spoil only their line."""
        handle: IO[str] = path.open(mode, encoding="utf-8", errors="replace")
        try:
            FileLock.lock(handle, wait=False)
        except BaseException:
            handle.close()
            raise
        return handle

    @staticmethod
    def note(intent: IO[str], stamp: Stamp | None) -> None:
        """Adds a list to those in question; on the disk when this returns.

        Args:
            intent: The open intent.
            stamp: The list's stamp. One that is not known names no list.

        Raises:
            OSError: It cannot be written.
        """
        named = None if stamp == NOT_KNOWN else stamp
        # A line that was cut off ends here, so it does not spoil this one.
        intent.write(f"\n{json.dumps(named)}\n")
        intent.flush()
        os.fsync(intent.fileno())

    @staticmethod
    def text(intent: IO[str]) -> str:
        """All an intent says, to tell whether it changed."""
        intent.seek(0)
        return intent.read()

    @classmethod
    def stamps(cls, intent: IO[str] | None) -> frozenset[Stamp]:
        """The lists in question.

        Args:
            intent: An open intent; none, or one that has ended, names no list.

        Returns:
            frozenset[Stamp]: Their stamps. A line that is not one counts for nothing.

        Raises:
            OSError: It cannot be read.
        """
        if intent is None or intent.closed:
            return frozenset()
        found = set()
        for line in cls.text(intent).splitlines():
            try:
                match json.loads(line):
                    case [int(inode), int(changed), int(size)]:
                        found.add((inode, changed, size))
            except (ValueError, RecursionError):
                continue
        return frozenset(found)

    @classmethod
    def rewritten(cls, listed: Path, before: Stamp | None, after: Stamp | None) -> None:
        """Keeps a list in question when somebody else than its start writes it again.

        Args:
            listed: The gate's list.
            before: Its stamp until now.
            after: The stamp it is about to have.

        Raises:
            OSError: The intent cannot be written.
        """
        path = cls.path_for(listed)
        if AdapterGenerations.missing(path):
            return
        with path.open("a+", encoding="utf-8", errors="replace") as intent:
            try:
                in_question = before in cls.stamps(intent)
            except OSError:  # Windows: its start runs and has it locked, and this is that list.
                in_question = True
            if in_question:
                cls.note(intent, after)

    @classmethod
    def clear(cls, intent: IO[str]) -> None:
        """Takes every list off the record; the file stays its holder's.

        Args:
            intent: The open file.

        Raises:
            OSError: It cannot be written; the lists then stay in question.
        """
        intent.seek(0)
        intent.truncate(0)
        intent.write("\n")
        intent.flush()

    @classmethod
    def names_any(cls, intent: IO[str]) -> bool:
        """Whether a start left something on record, also when the line was cut off."""
        return bool(cls.text(intent).strip())

    @staticmethod
    def remove(intent: IO[str]) -> None:
        """Removes a start file and lets go of it: no list is in question and no start holds it.

        The name goes while the lock is still held, so whoever takes the lock next sees that its
        file is none any more. Windows removes no open file; there the name goes right after.
        """
        path = Path(intent.name)
        try:
            path.unlink()
        except FileNotFoundError:
            intent.close()
        except OSError:
            intent.close()
            with suppress(OSError):
                path.unlink()
        else:
            intent.close()


__all__ = ["AdapterIntents"]
