"""The tasks this machine has claimed and not finished, and room for their results (tracker #1337).

A task's worker can die at any moment: the machine restarts, or the unit reaches its memory or time
limit. What it held then has to be cleared, and the primary's record of the task closed, by somebody
else. The consumer writes a claim before it starts the unit and removes it when nothing of the task
is left; a claim whose unit has ended is a task to clear up.

The claim holds the secret the task's report is signed with, so it is readable for this user only, in
a folder no task can reach. The task's token for its model calls is not in it.

Beside the claim is one file that says how far the task came:

* `.<id>.reserve`: the worker has no result yet. Its blocks are room for one on a full disk.
* `<id>.result`: there is a result, and it is not stored or delivered yet. A file that cannot be read
  means that the result itself could not be written: then only the checkout still has the changes.
* `<id>.kept`: that was reported, and the checkout stays for a while.
* none of them: the result is stored or delivered.
"""

import contextlib
import json
import os
import secrets
from collections.abc import Iterator
from dataclasses import asdict
from pathlib import Path
from typing import Any, Final

from dreamference.remote.cloud_private_files import (
    dir_names,
    load_json_at,
    open_private_dir,
    unlink_at,
    write_at,
)
from dreamference.remote.cloud_task_claim import Claim
from dreamference.remote.cloud_task_rules import ID_RE
from dreamference.vllm_server.model_gate_cloud import (
    HELD_RESULT,
    LOCAL_CLAIMS_DIR,
    LOCAL_REPORTS_DIR,
    REPORT_BODY_LIMIT,
)

CLAIMS_DIR: Final[str] = LOCAL_CLAIMS_DIR
KEPT: Final[str] = ".kept"
CLAIM_LIMIT: Final[int] = 4096
SUFFIX: Final[str] = ".json"


class TaskClaims:
    """The claims of one gate's state folder."""

    def __init__(self, state_dir: Path) -> None:
        """Set up for the gate's state folder."""
        self.state_dir = state_dir

    @staticmethod
    def reserve_name(task_id: str) -> str:
        """The file whose blocks are kept for this task's result."""
        return f".{task_id}.reserve"

    def write(self, claim: Claim) -> None:
        """Keep a claim, and room on the disk for the task's largest report.

        Raises:
            OSError: When either cannot be written; the task must then not start.
        """
        folder = self.state_dir / CLAIMS_DIR
        dfd = open_private_dir(folder, create=True)
        if dfd is None:
            raise PermissionError(f"{folder} is not a private folder")
        temp = f".{claim.task_id}.{secrets.token_hex(4)}.tmp"
        try:
            fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=dfd)
            with os.fdopen(fd, "wb") as handle:
                handle.write(json.dumps(asdict(claim)).encode())
            os.replace(temp, claim.task_id + SUFFIX, src_dir_fd=dfd, dst_dir_fd=dfd)
        finally:
            unlink_at(dfd, temp)
            os.close(dfd)
        self._reserve(claim.task_id)

    def _reserve(self, task_id: str) -> None:
        # The reports folder too, while there is room: a result is moved there.
        reports = open_private_dir(self.state_dir / LOCAL_REPORTS_DIR, create=True)
        if reports is not None:
            os.close(reports)
        with self._opened() as dfd:
            flags = os.O_WRONLY | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
            fd = os.open(self.reserve_name(task_id), flags, 0o600, dir_fd=dfd)
            try:
                if hasattr(os, "posix_fallocate"):
                    os.posix_fallocate(fd, 0, REPORT_BODY_LIMIT)
            finally:
                os.close(fd)

    @contextlib.contextmanager
    def _opened(self) -> Iterator[int]:
        """The claims folder; an `OSError` when it cannot be used."""
        folder = self.state_dir / CLAIMS_DIR
        dfd = open_private_dir(folder, create=True)
        if dfd is None:
            raise PermissionError(f"{folder} is not a private folder")
        try:
            yield dfd
        finally:
            os.close(dfd)

    def _rename(self, old: str, new: str) -> bool:
        """Rename a file of the folder, which needs no room on the disk."""
        with contextlib.suppress(OSError), self._opened() as dfd:
            os.replace(old, new, src_dir_fd=dfd, dst_dir_fd=dfd)
            return True
        return False

    def _changed_at(self, name: str) -> float | None:
        """When a file of the folder was last written; None when there is none.

        Raises:
            OSError: When that cannot be told now.
        """
        with contextlib.suppress(FileNotFoundError):
            return (self.state_dir / CLAIMS_DIR / name).lstat().st_mtime
        return None

    def begin_result(self, task_id: str) -> None:
        """Note that the task has a result, before the first try to write it."""
        if not self._rename(self.reserve_name(task_id), task_id + HELD_RESULT):
            with contextlib.suppress(OSError), self._opened() as dfd:
                flags = os.O_WRONLY | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
                os.close(os.open(task_id + HELD_RESULT, flags, 0o600, dir_fd=dfd))

    def hold(self, task_id: str, envelope: dict[str, Any]) -> bool:
        """Write a result into the room kept for it, so that it outlives its worker.

        Args:
            task_id: The task.
            envelope: The signed report, as the reports folder keeps it.

        Returns:
            bool: True when it is on the disk.
        """
        payload = json.dumps(envelope).encode()
        target = task_id + HELD_RESULT
        temp = f".{task_id}.{secrets.token_hex(4)}.tmp"
        with contextlib.suppress(OSError), self._opened() as dfd:
            names = dir_names(dfd)
            room = [name for name in (target, self.reserve_name(task_id)) if name in names]
            source = room[0] if room else temp
            try:
                write_at(dfd, source, payload, new=not room)
                os.replace(source, target, src_dir_fd=dfd, dst_dir_fd=dfd)
            finally:
                unlink_at(dfd, temp)
            return True
        return False

    def held(self, task_id: str) -> dict[str, Any] | None:
        """The result that waits here; None when the file was read whole and holds none.

        Raises:
            OSError: When it cannot be read now; it may be complete.
        """
        with self._opened() as dfd:
            found = load_json_at(dfd, task_id + HELD_RESULT, REPORT_BODY_LIMIT)
        return found if isinstance(found, dict) else None

    def has_result(self, task_id: str) -> bool:
        """Whether the task has a result that is not stored or delivered, readable or not."""
        return self._changed_at(task_id + HELD_RESULT) is not None

    def has_claim(self, task_id: str) -> bool:
        """Whether there is a claim of the task, readable or not; a doubt counts as yes."""
        try:
            return self._changed_at(task_id + SUFFIX) is not None
        except OSError:
            return True

    def unfinished(self, task_id: str) -> bool:
        """Whether the task's worker never came to a result."""
        return self._changed_at(self.reserve_name(task_id)) is not None

    def move_result(self, task_id: str, payload: bytes, folder: int) -> bool:
        """Move a held result into another folder of the same disk, which needs no room.

        Args:
            task_id: The task.
            payload: What the file must hold.
            folder: The other folder, open.
        """
        name = task_id + HELD_RESULT
        with contextlib.suppress(OSError), self._opened() as dfd:
            fd = os.open(name, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0), dir_fd=dfd)
            with os.fdopen(fd, "rb") as handle:
                if handle.read(len(payload) + 1) != payload:
                    return False
            os.replace(name, task_id + SUFFIX, src_dir_fd=dfd, dst_dir_fd=folder)
            return True
        return False

    def keep_checkout(self, task_id: str, *, told: bool = True) -> None:
        """Note that a result which could not be written was reported as that, or take it back."""
        names = task_id + HELD_RESULT, task_id + KEPT
        self._rename(*(names if told else names[::-1]))

    def kept_since(self, task_id: str) -> float | None:
        """Since when a checkout stays in place of its result; None when none does."""
        return self._changed_at(task_id + KEPT)

    def forget_result(self, task_id: str) -> None:
        """Remove a result that is stored or delivered."""
        self._unlink(task_id + HELD_RESULT)

    def _unlink(self, *names: str) -> None:
        dfd = open_private_dir(self.state_dir / CLAIMS_DIR, create=False)
        if dfd is not None:
            for name in names:
                unlink_at(dfd, name)
            os.close(dfd)

    def one(self, task_id: str) -> Claim | None:
        """The claim of one task."""
        return next((claim for claim in self.all() if claim.task_id == task_id), None)

    def all(self) -> list[Claim]:
        """Every claim that can be read now; a file that is none is removed."""
        dfd = open_private_dir(self.state_dir / CLAIMS_DIR, create=False)
        if dfd is None:
            return []
        claims = []
        try:
            for name in dir_names(dfd):
                if not name.endswith(SUFFIX):
                    continue
                try:
                    claim = self._claim(load_json_at(dfd, name, CLAIM_LIMIT))
                except OSError:
                    continue  # the next pass tries again
                if claim is None or claim.task_id + SUFFIX != name:
                    unlink_at(dfd, name)
                    continue
                claims.append(claim)
        finally:
            os.close(dfd)
        return claims

    @staticmethod
    def _claim(document: object) -> Claim | None:
        if not isinstance(document, dict):
            return None
        with contextlib.suppress(TypeError):
            claim = Claim(**document)
            texts = (claim.task_id, claim.job_id, claim.secret, claim.runtime)
            if all(isinstance(text, str) for text in texts) and ID_RE.fullmatch(claim.task_id):
                return claim
        return None

    def drop(self, task_id: str) -> None:
        """Forget a task of which nothing is left, and free the room kept for it."""
        # The claim last: a pass that ends in between finds it again.
        self._unlink(
            self.reserve_name(task_id), task_id + HELD_RESULT, task_id + KEPT, task_id + SUFFIX
        )
