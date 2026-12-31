"""The users' folders in the primary's backup (FRONTDOOR R38): conversations, results and sessions.

They can be hundreds of megabytes, so they do not go into the backup file, which is made in memory.
They are written as a stream into a file of their own beside it: a compressed tar in a `SealedFile`.
Its key is random and is kept in the encrypted backup.
"""

import contextlib
import gzip
import io
import json
import os
import re
import shutil
import tarfile
import tempfile
from collections.abc import Iterator
from pathlib import Path, PurePosixPath
from typing import IO, Final

from dreamference.admin.backup_error import BackupError
from dreamference.admin.sealed_file import CHUNK, DAMAGED, SealedFile

SUFFIX: Final[str] = ".folders"
HOME: Final[str] = ".ragon"
ROLLOUT_DIRS: Final[tuple[str, ...]] = ("sessions", "archived_sessions")
TITLE_INDEX: Final[str] = "session_index.jsonl"
NAMES: Final[tuple[str, ...]] = ("ask", *ROLLOUT_DIRS, TITLE_INDEX)
UUID: Final[str] = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"
ROLLOUT: Final[re.Pattern[str]] = re.compile(
    rf"rollout-.{{19}}-(?:{UUID}_)?({UUID})\.jsonl(?:\.zst)?"
)
OTHER_HOMES: Final[str] = "/var/lib/ragon-accounts"  # as accounts_home.HOMES
PARENT: Final[str] = ".."
RESERVE_BYTES: Final[int] = 2 * 1024**3
LINKED: Final[str] = (
    "{path} is a link to a place outside the Ragon folder, and a restore does not write through "
    "it. Nothing was restored; make it a folder again and restore once more."
)


class BackupFolders:
    """Writes and reads the file with the users' folders of one home."""

    class Exactly(io.RawIOBase):
        """Reads exactly `size` bytes of a file: what is missing at its end is zeros."""

        def __init__(self, source: IO[bytes], size: int) -> None:
            """Binds the open file and the size its header promised."""
            super().__init__()
            self.source, self.left = source, size

        def read(self, size: int = -1) -> bytes:
            """Reads up to `size` bytes, all that is left when it is negative."""
            wanted = self.left if size < 0 else min(size, self.left)
            data = self.source.read(wanted)
            self.left -= wanted
            return data.ljust(wanted, b"\0")

    def __init__(self, home: Path) -> None:
        """Binds the user's home; the folders are in its Ragon home."""
        self.root = home / HOME

    def _files(self) -> Iterator[tuple[str, Path]]:
        for name in NAMES:
            top = self.root / name
            if top.is_file() and not top.is_symlink():
                yield name, top
            found = (Path(folder) / file for folder, _, files in os.walk(top) for file in files)
            for path in sorted(found):
                if path.is_file() and not path.is_symlink():
                    yield path.relative_to(self.root).as_posix(), path

    @staticmethod
    def others() -> int:
        """Returns how many users have a Linux account and a home of their own on this machine."""
        return sum(1 for path in Path(OTHER_HOMES).glob("*") if path.is_dir())

    def size(self) -> int:
        """Returns how many bytes there are to back up."""
        total = 0
        for _, path in self._files():
            with contextlib.suppress(OSError):  # a session that was deleted meanwhile
                total += path.stat().st_size
        return total

    def write(self, folder: Path, name: str, key: bytes) -> str:
        """Writes the file `name` into `folder`, whole or not at all.

        Returns:
            str: Empty, or why the folders are not in this backup.
        """
        size = self.size()
        if size + RESERVE_BYTES > shutil.disk_usage(folder).free:
            return f"the users' folders ({size // 10**6} MB) are left out: not enough free space"
        handle, staged = tempfile.mkstemp(dir=folder, prefix=".tmp-")
        try:
            with os.fdopen(handle, "wb") as target:
                self._write_all(SealedFile.Writer(target, key, name))
                target.flush()
                os.fsync(target.fileno())
            Path(staged).chmod(0o600)
            Path(staged).replace(folder / name)
        except BaseException:
            Path(staged).unlink(missing_ok=True)
            raise
        return ""

    def _write_all(self, sealed: SealedFile.Writer) -> None:
        # Python 3.11 cannot set the gzip level through tarfile's stream mode.
        with (
            gzip.GzipFile(filename="", fileobj=sealed, mode="wb", compresslevel=6) as compressed,
            tarfile.open(fileobj=compressed, mode="w|") as archive,
        ):
            for inner, path in self._files():
                self._add(archive, inner, path)
        sealed.finish()

    def _add(self, archive: tarfile.TarFile, inner: str, path: Path) -> None:
        try:
            source = path.open("rb")
        except FileNotFoundError:
            return
        with source:
            found = os.fstat(source.fileno())
            entry = tarfile.TarInfo(inner)
            entry.size, entry.mtime, entry.mode = found.st_size, int(found.st_mtime), 0o600
            # A session that is running grows meanwhile: only the size in the header is read. One
            # that was cut short is filled up, or every file after it would be lost.
            archive.addfile(entry, self.Exactly(source, found.st_size))

    def check(self, folder: Path, name: str, key: bytes) -> None:
        """Reads the whole file and raises `BackupError` when anything in it was changed."""
        for _entry, _source in self._entries(folder, name, key):
            pass

    def check_restore(self, folder: Path, name: str, key: bytes) -> None:
        """`check`, and refuses a restore that would have to write through a link.

        Asked before anything of a backup is put back, so a refused restore changed nothing.
        """
        live_rollouts = self._live_rollouts()
        root = self.root.resolve()
        outside: Path | None = None
        for entry, _source in self._entries(folder, name, key):
            target = self.root / entry.name
            if outside is not None or self._stays(target, entry.name, live_rollouts):
                continue
            if not target.parent.resolve().is_relative_to(root):
                parents = [self.root / part for part in PurePosixPath(entry.name).parents]
                links = [part for part in parents[-2::-1] if part.is_symlink()]
                outside = links[0] if links else target.parent
        # Raised after the last entry: a damaged file is reported as damaged first.
        if outside is not None:
            raise BackupError(LINKED.format(path=outside))

    @staticmethod
    def _stays(target: Path, name: str, live_rollouts: set[str]) -> bool:
        """Whether a restore leaves this entry alone: the file, or its session, is there."""
        inner = PurePosixPath(name)
        rollout = ROLLOUT.fullmatch(inner.name) if inner.parts[0] in ROLLOUT_DIRS else None
        return (
            target.exists() or target.is_symlink() or bool(rollout and rollout[1] in live_rollouts)
        )

    def _live_rollouts(self) -> set[str]:
        ids = set()
        for directory in ROLLOUT_DIRS:
            top = self.root / directory
            if top.is_symlink():
                continue
            paths = (Path(folder) / name for folder, _, names in os.walk(top) for name in names)
            for path in paths:
                match = ROLLOUT.fullmatch(path.name)
                if match and not path.is_symlink() and path.is_file():
                    ids.add(match[1])
        return ids

    @staticmethod
    def _title_lines(data: bytes) -> dict[str, bytes]:
        entries: dict[str, bytes] = {}
        for line in data.splitlines():
            entry = json.loads(line.decode("utf-8"))
            if (
                not isinstance(entry, dict)
                or not isinstance(entry.get("id"), str)
                or not isinstance(entry.get("thread_name"), str)
                or not isinstance(entry.get("updated_at"), str)
            ):
                raise ValueError("invalid session index entry")
            entries[entry["id"]] = line + b"\n"
        return entries

    @classmethod
    def _restore_titles(cls, target: Path, source: IO[bytes]) -> None:
        if target.is_symlink() or not target.is_file():
            return
        try:
            titles = cls._title_lines(source.read())
            # Append to the existing index so concurrent appends are not lost to a rewrite.
            descriptor = os.open(target, os.O_APPEND | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0))
            with os.fdopen(descriptor, "r+b", buffering=0) as index:
                live = index.read()
                if live and not live.endswith(b"\n"):
                    return
                known = cls._title_lines(live)
                missing = b"".join(line for thread, line in titles.items() if thread not in known)
                index.write(missing)
        except (ValueError, FileNotFoundError):
            # Leave unreadable index entries and a concurrently removed index alone.
            return

    def restore(self, folder: Path, name: str, key: bytes) -> int:
        """Restores missing files and titles while keeping the live rollout locations.

        Returns:
            int: How many files were not put back because they were there.
        """
        kept = 0
        live_rollouts = self._live_rollouts()
        for entry, source in self._entries(folder, name, key):
            target = self.root / entry.name
            if self._stays(target, entry.name, live_rollouts):
                if entry.name == TITLE_INDEX:
                    self._restore_titles(target, source)
                kept += 1
                continue
            target.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            if not target.parent.resolve().is_relative_to(self.root.resolve()):
                raise BackupError(DAMAGED.format(file=name))
            handle, staged = tempfile.mkstemp(dir=target.parent, prefix=".tmp-")
            try:
                with os.fdopen(handle, "wb") as out:
                    shutil.copyfileobj(source, out, CHUNK)
                os.utime(staged, (entry.mtime, entry.mtime))
                os.link(staged, target)  # never over a file that was made meanwhile
            except FileExistsError:
                kept += 1
            finally:
                Path(staged).unlink(missing_ok=True)
        return kept

    @classmethod
    def _entries(
        cls, folder: Path, name: str, key: bytes
    ) -> Iterator[tuple[tarfile.TarInfo, IO[bytes]]]:
        try:
            with (folder / name).open("rb") as file:
                reader = io.BufferedReader(SealedFile.Reader(file, key, name), CHUNK)
                with tarfile.open(fileobj=reader, mode="r|gz") as archive:
                    yield from ((entry, cls._content(archive, entry)) for entry in archive)
                # To the last chunk: a file that was cut short ends before it.
                while reader.read(CHUNK):
                    pass
        except (OSError, ValueError, tarfile.TarError, EOFError) as error:
            raise BackupError(DAMAGED.format(file=name)) from error

    @staticmethod
    def _content(archive: tarfile.TarFile, entry: tarfile.TarInfo) -> IO[bytes]:
        """A plain file under one of `NAMES`; anything else was never written by `write`."""
        inner = PurePosixPath(entry.name)
        source = archive.extractfile(entry) if entry.isreg() else None
        if source is None or PARENT in inner.parts or inner.parts[0] not in NAMES:
            raise ValueError(entry.name)
        return source


__all__ = ["SUFFIX", "BackupFolders"]
