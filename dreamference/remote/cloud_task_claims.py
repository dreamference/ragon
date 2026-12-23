"""The tasks this machine has claimed and not finished, and room for their results (tracker #1337).

A task's worker can die at any moment: the machine restarts, or the unit reaches its memory or time
limit. What it held then has to be cleared, and the primary's record of the task closed, by somebody
else. The consumer writes a claim before it starts the unit and removes it when nothing of the task
is left; a claim whose unit has ended is a task to clear up.

The claim holds the secret the task's report is signed with, so it is readable for this user only, in
a folder no task can reach. The task's token for its model calls is not in it.
"""

import contextlib
import json
import os
import secrets
from dataclasses import asdict
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_private_files import (
    dir_names,
    open_private_dir,
    read_json_at,
    unlink_at,
)
from dreamference.remote.cloud_task_claim import Claim
from dreamference.remote.cloud_task_rules import ID_RE
from dreamference.vllm_server.model_gate_cloud import LOCAL_REPORTS_DIR, REPORT_BODY_LIMIT

CLAIMS_DIR: Final[str] = "cloud-claims"
CLAIM_LIMIT: Final[int] = 4096
SUFFIX: Final[str] = ".json"


class TaskClaims:
    """The claims of one gate's state folder."""

    def __init__(self, state_dir: Path) -> None:
        """Set up for the gate's state folder."""
        self.state_dir = state_dir

    @staticmethod
    def reserve_name(task_id: str) -> str:
        """The file in the reports folder whose blocks are kept for this task's report."""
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
        dfd = open_private_dir(self.state_dir / LOCAL_REPORTS_DIR, create=True)
        if dfd is None:
            return  # no report is kept there either: it is delivered, or its worker holds it
        try:
            flags = os.O_WRONLY | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
            fd = os.open(self.reserve_name(task_id), flags, 0o600, dir_fd=dfd)
            try:
                if hasattr(os, "posix_fallocate"):
                    os.posix_fallocate(fd, 0, REPORT_BODY_LIMIT)
            finally:
                os.close(fd)
        finally:
            os.close(dfd)

    def all(self) -> list[Claim]:
        """Every claim; a file that is none is removed."""
        dfd = open_private_dir(self.state_dir / CLAIMS_DIR, create=False)
        if dfd is None:
            return []
        claims = []
        try:
            for name in dir_names(dfd):
                if not name.endswith(SUFFIX):
                    continue
                claim = self._claim(read_json_at(dfd, name, CLAIM_LIMIT))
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
        for folder, name in (
            (LOCAL_REPORTS_DIR, self.reserve_name(task_id)),
            (CLAIMS_DIR, task_id + SUFFIX),
        ):
            dfd = open_private_dir(self.state_dir / folder, create=False)
            if dfd is not None:
                unlink_at(dfd, name)
                os.close(dfd)
