"""Diffs that do not fit in a task's report, kept as files on the primary (tracker #1337).

A report is JSON, where some characters of a diff take two to six bytes. So a diff that is small enough
for a task can still be too large for its report. It is then kept here, and the report says where.
"""

import os
import secrets
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_private_files import dir_names, open_private_dir, unlink_at, write_at

DIFFS_DIR: Final[str] = "cloud-diffs"
DIFF_SUFFIX: Final[str] = ".diff"


class KeptDiffs:
    """The diffs one gate's state folder keeps as files."""

    def __init__(self, state_dir: Path) -> None:
        """Set up for the gate's state folder."""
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

    def prune(self, before: float) -> None:
        """Remove the files written before a time."""
        dfd = open_private_dir(self.folder, create=False)
        if dfd is None:
            return
        try:
            for name in dir_names(dfd):
                if os.stat(name, dir_fd=dfd, follow_symlinks=False).st_mtime < before:
                    unlink_at(dfd, name)
        except OSError:
            return  # the next pass tries again
        finally:
            os.close(dfd)
