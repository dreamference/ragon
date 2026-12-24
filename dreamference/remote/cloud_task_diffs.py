"""Diffs that exceed the report or member storage limit, kept on the primary.

A report is JSON, where some characters of a diff take two to six bytes. So a diff that is small enough
for a task can still be too large for its report. The runner keeps those here. The gate keeps diffs
that exceed the member's quota in its writable store. The task names the file in either case.
"""

import contextlib
import os
import secrets
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_private_files import dir_names, open_private_dir, unlink_at, write_at
from dreamference.vllm_server.model_gate_cloud import DIFF_SUFFIX, DIFFS_DIR, FINAL, CloudTasks

# An empty file beside a diff; its time is when the user was told of the diff. The gate's record of the
# task has that time too, but a full history drops the record.
TOLD_SUFFIX: Final[str] = ".told"


class KeptDiffs:
    """The diffs one gate's state folder keeps as files."""

    def __init__(self, state_dir: Path, *, store: Path | None = None) -> None:
        """Set up for the gate's state folder."""
        self.state_dir = state_dir
        self.folder = (state_dir if store is None else store) / DIFFS_DIR

    @staticmethod
    def said(task_id: str, days: int) -> str:
        """What the task's report says in place of the diff."""
        return (
            "The task finished, but its diff is too large for its report. The primary keeps it for "
            f"{days} days in the gate's state folder, as {DIFFS_DIR}/{task_id}{DIFF_SUFFIX}."
        )

    def keep(self, task_id: str, diff: str) -> bool:
        """Write a diff to its file; True when it is on the disk."""
        dfd = open_private_dir(self.folder, create=True)
        if dfd is None:
            return False
        temp = f".{task_id}.{secrets.token_hex(4)}.tmp"
        try:
            write_at(dfd, temp, diff.encode())
            os.replace(temp, task_id + DIFF_SUFFIX, src_dir_fd=dfd, dst_dir_fd=dfd)
        except OSError:
            return False
        finally:
            unlink_at(dfd, temp)
            os.close(dfd)
        return True

    def prune(self, now: float, keep_s: float, waits: Callable[[str], bool]) -> None:
        """Remove the files whose task has ended for its user longer ago than they are kept.

        While a report still waits here its user cannot see where the diff is, so the file's time
        starts again at each pass.

        Args:
            now: The time of this pass.
            keep_s: How long a file stays, in seconds.
            waits: Whether a task's report is on this machine, still to be taken.
        """
        dfd = open_private_dir(self.folder, create=False)
        if dfd is None:
            return
        try:
            for name in dir_names(dfd):
                if not name.endswith(TOLD_SUFFIX):
                    self._prune_one(dfd, name, (now, now - keep_s), waits)
            left = dir_names(dfd)
            for name in left:
                if name.endswith(TOLD_SUFFIX) and self._diff_of(name) not in left:
                    unlink_at(dfd, name)
        except OSError:
            return  # the next pass tries again
        finally:
            os.close(dfd)

    @staticmethod
    def _diff_of(told: str) -> str:
        return told.removeprefix(".").removesuffix(TOLD_SUFFIX) + DIFF_SUFFIX

    def _prune_one(
        self, dfd: int, name: str, times: tuple[float, float], waits: Callable[[str], bool]
    ) -> None:
        now, before = times
        task_id = name.removesuffix(DIFF_SUFFIX)
        # A file of which something cannot be told now stays for the next pass.
        with contextlib.suppress(OSError, ValueError):
            if waits(task_id):
                os.utime(name, (now, now), dir_fd=dfd, follow_symlinks=False)
                unlink_at(dfd, f".{task_id}{TOLD_SUFFIX}")
            elif not name.endswith(DIFF_SUFFIX):  # what a killed writer left
                if self._time_of(dfd, name) < before:
                    unlink_at(dfd, name)
            elif self._over(dfd, task_id, now, before):
                unlink_at(dfd, name)

    @staticmethod
    def _time_of(dfd: int, name: str) -> float:
        return os.stat(name, dir_fd=dfd, follow_symlinks=False).st_mtime

    def _over(self, dfd: int, task_id: str, now: float, before: float) -> bool:
        """Whether a file was written, and its user told of it, before a time.

        Asked after `waits`: the gate stores a report before it removes it. The first pass that finds
        the task ended notes when that was. If the task has left the history by then, nobody knows
        when, and the file's days start with that pass.
        """
        written, told = self._time_of(dfd, task_id + DIFF_SUFFIX), f".{task_id}{TOLD_SUFFIX}"
        noted = True
        try:
            if max(written, self._time_of(dfd, told)) >= before:
                return False
        except FileNotFoundError:
            noted = False
        task = CloudTasks(str(self.state_dir)).load()["tasks"].get(task_id)
        if task and task["status"] not in FINAL:
            return written < before
        ended = float(task["updated_at"]) if task else None
        if not noted:
            ended = now if ended is None else ended
            write_at(dfd, told, b"")  # with the time of now, until the next line
            os.utime(told, (ended, ended), dir_fd=dfd, follow_symlinks=False)
        return written < before and (ended is None or ended < before)
