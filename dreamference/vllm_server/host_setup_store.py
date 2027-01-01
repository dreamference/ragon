"""Protected storage for the host setup journal and its shared lock."""

import json
import os
import stat
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from tempfile import NamedTemporaryFile
from typing import Final, cast

from dreamference.config.file_lock import FileLock
from dreamference.vllm_server.setup_record import (
    PENDING,
    PRESERVED,
    QUEUED,
    RESTORED,
    RESTORING,
    VERIFIED,
    SetupRecord,
    valid_boot_id,
)

_PRIVATE_MODE: Final = 0o600
_VERSION: Final = 1
_BOOT_ID_FIELD: Final = "boot_id"
_RECORD_FIELDS: Final = frozenset(SetupRecord.__annotations__) - {_BOOT_ID_FIELD}
_STATUSES: Final = frozenset({QUEUED, PENDING, VERIFIED, RESTORING, RESTORED, PRESERVED})


def sync_directory(path: Path) -> None:
    """Flush directory entries after creating, replacing or removing a file."""
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def replace_text(path: Path, text: str, mode: int = _PRIVATE_MODE) -> None:
    """Atomically replace a text file in an already trusted directory."""
    with NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False) as handle:
        temp = Path(handle.name)
        try:
            os.fchmod(handle.fileno(), mode)
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
            temp.replace(path)
            sync_directory(path.parent)
        finally:
            temp.unlink(missing_ok=True)


class HostSetupStore:
    """Keep setup state outside application data, under administrator ownership."""

    def __init__(self, directory: Path, owner: int, trust_root: Path) -> None:
        """Use the given state directory and the adapter's filesystem trust anchor."""
        self.directory = directory
        self.journal = directory / "journal.json"
        self.owner = owner
        self.trust_root = trust_root

    def trusted_directory(self, directory: Path) -> None:
        """Refuse symlinks and writable ancestors of a privileged setup path."""
        if not directory.is_relative_to(self.trust_root):
            raise OSError("setup path is outside the trusted filesystem")
        for path in (directory, *directory.parents):
            info = path.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != self.owner or info.st_mode & 0o022:
                raise OSError(f"setup directory is not protected: {path}")
            if path == self.trust_root:
                break

    def _open(self, path: Path, flags: int) -> int:
        fd = os.open(path, flags | os.O_NOFOLLOW | os.O_NONBLOCK, _PRIVATE_MODE)
        info = os.fstat(fd)
        if (
            not stat.S_ISREG(info.st_mode)
            or info.st_uid != self.owner
            or stat.S_IMODE(info.st_mode) != _PRIVATE_MODE
            or info.st_nlink != 1
        ):
            os.close(fd)
            raise OSError(f"setup file is not protected: {path}")
        return fd

    def load(self) -> tuple[bool, list[SetupRecord]]:
        """Read the whole record, rejecting unknown versions and malformed inverses."""
        self.trusted_directory(self.directory.parent)
        try:
            self.trusted_directory(self.directory)
            fd = self._open(self.journal, os.O_RDONLY)
        except FileNotFoundError:
            return False, []
        with os.fdopen(fd, encoding="utf-8") as handle:
            data = json.load(handle)
        if (
            not isinstance(data, dict)
            or set(data) != {"version", "restoring", "actions"}
            or type(data["version"]) is not int
            or data["version"] != _VERSION
            or type(data["restoring"]) is not bool
            or not isinstance(data["actions"], list)
        ):
            raise ValueError("invalid or unsupported setup journal")
        actions: list[SetupRecord] = []
        seen: set[str] = set()
        for row in data["actions"]:
            if (
                not isinstance(row, dict)
                or row.keys() - {_BOOT_ID_FIELD} != _RECORD_FIELDS
                or (_BOOT_ID_FIELD in row and not valid_boot_id(row[_BOOT_ID_FIELD]))
                or not isinstance(row["target"], str)
                or row["target"] in seen
                or not isinstance(row["status"], str)
                or row["status"] not in _STATUSES
                or (not data["restoring"] and row["status"] not in {QUEUED, PENDING, VERIFIED})
                or type(row["before"]) not in {int, str, type(None)}
                or type(row["after"]) not in {int, str, type(None)}
                or row["before"] == row["after"]
            ):
                raise ValueError("invalid setup journal action")
            seen.add(row["target"])
            actions.append(cast(SetupRecord, row))
        return data["restoring"], actions

    @contextmanager
    def locked(self) -> Iterator[None]:
        """Serialize setup and restore without replacing the lock inode."""
        self.trusted_directory(self.directory.parent)
        try:
            self.directory.mkdir(mode=0o700)
        except FileExistsError:
            pass
        else:
            sync_directory(self.directory.parent)
        self.trusted_directory(self.directory)
        fd = self._open(self.directory / "lock", os.O_RDWR | os.O_CREAT)
        with os.fdopen(fd, "r+b") as handle:
            FileLock.lock(handle)
            yield

    def save(self, actions: list[SetupRecord], *, restoring: bool) -> None:
        """Commit a journal transition before changing host state."""
        data = {"version": _VERSION, "restoring": restoring, "actions": actions}
        replace_text(self.journal, json.dumps(data) + "\n")

    def clear(self) -> None:
        """Forget a transaction after every inverse has been reconciled."""
        self.journal.unlink(missing_ok=True)
        sync_directory(self.directory)
