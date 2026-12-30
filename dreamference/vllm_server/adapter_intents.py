"""What a start is about to do to its gate's list, on record before it does it.

A start removes the port's engine, writes its own list and runs its own engine. Cut off in between,
it leaves a list whose engine never came or is gone. The intent, `adapters-<port>.json.start` beside
the list, tells whoever comes next that this may be so, and of which lists:

- It is there from before the old engine is removed until the start has its engine, or has none and
  has withdrawn the list. A start that ends well leaves no intent.
- The start keeps it open and locked. The system ends that lock with the process, so an intent
  nobody holds is one of a start that broke off.
- It holds the stamps of the lists in question, one to a line: the one the start found, and its own,
  written down before that is put in place. A list with another stamp is not in question.

It is made, written, asked for and removed under the lock of its list; a start that is refused that
lock still makes it, so that the list is not left to nobody. Whether the list goes
depends on the engine, which only Docker knows (`AdapterServing.settle`).
"""

import json
import os
from pathlib import Path
from typing import IO, Final

from dreamference.config.file_lock import FileLock
from dreamference.vllm_server.adapter_generations import AdapterGenerations
from dreamference.vllm_server.adapter_lists import NOT_KNOWN, Stamp

SUFFIX: Final[str] = ".start"


class AdapterIntents:
    """Makes, reads and ends the intents of starts. Under the lock of the list, if it can be had."""

    @staticmethod
    def path_for(listed: Path) -> Path:
        """The intent that belongs to a gate's list."""
        return listed.with_name(f"{listed.name}{SUFFIX}")

    @classmethod
    def begin(cls, listed: Path, found: Stamp | None) -> IO[str]:
        """Puts a start's intent on record. What a start that broke off left there is kept.

        Args:
            listed: The gate's list.
            found: The stamp of the list the start found; None when there was none.

        Returns:
            IO[str]: The intent, the start's while it is open.

        Raises:
            OSError: It cannot be written, or a start that still runs has it.
        """
        intent = cls._held(cls.path_for(listed), "a+")
        try:
            cls.note(intent, found)
        except BaseException:
            intent.close()
            raise
        return intent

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
        """Opens an intent and locks it, or raises."""
        handle: IO[str] = path.open(mode, encoding="utf-8")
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
            except ValueError:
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
        with path.open("a+", encoding="utf-8") as intent:
            try:
                in_question = before in cls.stamps(intent)
            except OSError:  # Windows: its start runs and has it locked, and this is that list.
                in_question = True
            if in_question:
                cls.note(intent, after)

    @staticmethod
    def end(intent: IO[str] | None) -> None:
        """Removes an intent: no list is in question any more. One that has ended is left alone."""
        AdapterGenerations.release(intent)


__all__ = ["AdapterIntents"]
