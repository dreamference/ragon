"""Diffs that do not fit in a task's report, kept as files on the primary (tracker #1337).

A report is JSON, where some characters of a diff take two to six bytes. So a diff that is small enough
for a task can still be too large for its report. It is then kept here, and the report says where.
"""

import contextlib
import os
import secrets
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_private_files import dir_names, open_private_dir, unlink_at, write_at
from dreamference.vllm_server.model_gate_cloud import FINAL, CloudTasks

DIFFS_DIR: Final[str] = "cloud-diffs"
DIFF_SUFFIX: Final[str] = ".diff"
# An empty file beside a diff; its time is when the task's user could first see where the diff is.
SHOWN_SUFFIX: Final[str] = ".shown"


class KeptDiffs:
    """The diffs one gate's state folder keeps as files."""

    def __init__(self, state_dir: Path) -> None:
        """Set up for the gate's state folder."""
        self.state_dir = state_dir
        self.folder = state_dir / DIFFS_DIR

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
        """Remove the files that their task's user has been able to find for longer than they are kept.

        That time is written beside the diff when a pass first sees it: the gate's own record of the
        task can go at any moment, as the oldest of a full history (tracker #1468).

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
                self._prune_one(dfd, name, (now, keep_s), waits)
        except OSError:
            return  # the next pass tries again
        finally:
            os.close(dfd)

    def _prune_one(
        self, dfd: int, name: str, times: tuple[float, float], waits: Callable[[str], bool]
    ) -> None:
        now, keep_s = times
        # A file of which something cannot be told now stays for the next pass.
        with contextlib.suppress(OSError, ValueError):
            if name.endswith(DIFF_SUFFIX):
                self._prune_diff(dfd, name.removesuffix(DIFF_SUFFIX), times, waits)
            elif self._left_over(dfd, name, now - keep_s):
                unlink_at(dfd, name)

    def _prune_diff(
        self, dfd: int, task_id: str, times: tuple[float, float], waits: Callable[[str], bool]
    ) -> None:
        now, keep_s = times
        shown = task_id + SHOWN_SUFFIX
        try:
            since = os.stat(shown, dir_fd=dfd, follow_symlinks=False).st_mtime
        except FileNotFoundError:
            if waits(task_id):
                return
            since = self._ended(task_id, now)
            write_at(dfd, shown, b"")
            os.utime(shown, (since, since), dir_fd=dfd, follow_symlinks=False)
        if since < now - keep_s:
            unlink_at(dfd, task_id + DIFF_SUFFIX)
            unlink_at(dfd, shown)

    def _ended(self, task_id: str, now: float) -> float:
        """When the gate's record showed a task as ended; now, when there is no such record.

        Asked after `waits`: the gate stores a report before it removes it.
        """
        task = CloudTasks(str(self.state_dir)).load()["tasks"].get(task_id)
        return float(task["updated_at"]) if task and task["status"] in FINAL else now

    @staticmethod
    def _left_over(dfd: int, name: str, before: float) -> bool:
        """Whether a file that is no diff is one an interrupted write or removal left."""
        if name.endswith(SHOWN_SUFFIX):
            return name.removesuffix(SHOWN_SUFFIX) + DIFF_SUFFIX not in dir_names(dfd)
        return os.stat(name, dir_fd=dfd, follow_symlinks=False).st_mtime < before
