"""The records of the admin jobs, read so that one that cannot be read now is not taken for none.

`AdminJobs.read` and `AdminJobs.records` leave such a record out. For the count of the runs, and for
what becomes of a task, that would say that its worker has ended.
"""

import errno
import json
import os
import stat
from pathlib import Path
from typing import Any, Final

from dreamference.admin.jobs import JOB_ID, RECORD_FILE, AdminJobs

# The file is not there (its job was pruned, or is being made), or is a link: no record.
ABSENT: Final[frozenset[int]] = frozenset({errno.ENOENT, errno.ENOTDIR, errno.ELOOP})


class JobRecords:
    """What the job store says, and what it cannot say now."""

    @classmethod
    def read(cls, job_id: str) -> dict[str, Any] | None:
        """The record of one job, None when there is none.

        Raises:
            OSError: When it is there and cannot be read now.
        """
        if not JOB_ID.fullmatch(job_id):
            return None
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        try:
            descriptor = os.open(AdminJobs.jobs_dir() / job_id / RECORD_FILE, flags)
        except OSError as error:
            if error.errno in ABSENT:
                return None
            raise
        with os.fdopen(descriptor, "rb") as handle:
            if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                return None
            raw = handle.read()
        try:
            record = json.loads(raw)
        except (ValueError, RecursionError):
            return None
        return record if isinstance(record, dict) and record.get("id") == job_id else None

    @classmethod
    def all(cls) -> tuple[list[dict[str, Any]], list[str]]:
        """Every record that can be read now, and the ids of the jobs whose record cannot.

        Raises:
            OSError: When the store itself cannot be listed now.
        """
        records, unread = [], []
        for job_id in cls._names(AdminJobs.jobs_dir()):
            try:
                record = cls.read(job_id)
            except OSError:
                unread.append(job_id)
                continue
            if record is not None:
                records.append(record)
        return records, unread

    @staticmethod
    def _names(folder: Path) -> list[str]:
        try:
            return sorted(entry.name for entry in folder.iterdir() if JOB_ID.fullmatch(entry.name))
        except FileNotFoundError:
            return []

    @classmethod
    def status(cls, job_id: str) -> dict[str, Any] | None:
        """One job's record, settled against its unit first, None when there is none.

        Raises:
            OSError: When it cannot be read or settled now.
        """
        record = cls.read(job_id)
        if record is None or not AdminJobs.is_stale(record):
            return record
        AdminJobs.interrupt(job_id)
        return cls.read(job_id)
