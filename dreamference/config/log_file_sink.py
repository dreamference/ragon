"""The file sink (LOGGING §3.2, §6.1): `<component>.log` with rotation that two processes can share."""

import ctypes
import gzip
import os
import re
import shutil
import time
import zlib
from collections.abc import Callable
from contextlib import ExitStack, suppress
from pathlib import Path
from stat import S_ISREG
from typing import IO, Final

from dreamference.config.file_lock import FileLock

try:  # Windows only
    import msvcrt
except ImportError:  # pragma: no cover
    msvcrt = None  # type: ignore[assignment]

MAX_BYTES: Final[int] = 10 * 1024 * 1024
KEEP_FILES: Final[int] = 5
MAX_AGE_S: Final[int] = 14 * 24 * 3600
DIAGNOSTICS_MAX_BYTES: Final[int] = 256 * 1024 * 1024
TRACE_MAX_BYTES: Final[int] = 64 * 1024 * 1024
# Provisional O-A2 limits pending the telemetry budget freeze.
TELEMETRY_QUEUE_MAX_BYTES: Final[int] = 8 * 1024 * 1024
TELEMETRY_RECORD_MAX_BYTES: Final[int] = 4 * 1024
REOPEN_CHECK_S: Final[float] = 1.0
WINDOWS_OS_NAME: Final[str] = "nt"
WIN_APPEND_ACCESS: Final[int] = 0x00100004
WIN_DELETE_ACCESS: Final[int] = 0x00010000
WIN_SHARE_ALL: Final[int] = 0x07
WIN_OPEN_EXISTING: Final[int] = 3
WIN_OPEN_ALWAYS: Final[int] = 4
WIN_REFUSED: Final[tuple[int, int]] = (5, 32)  # access denied, sharing violation
WIN_ATTR_NORMAL: Final[int] = 0x80
# A gzip header with a name and nothing else: its flags, and where the name starts.
GZIP_NAME_ONLY: Final[int] = 8
GZIP_NAME_AT: Final[int] = 10


_CLOSED_LOG: Final[re.Pattern[str]] = re.compile(
    r"([a-zA-Z0-9_-]+)\.(?:[2-9]|[1-9][0-9]+)\.log\.gz"
)


def _remove_closed_log(path: Path, component: str, scanned: os.stat_result) -> int:
    lock_path = path.with_name(f"{component}.lock")
    flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
    try:
        with os.fdopen(os.open(lock_path, flags, 0o600), "r+b") as lock:
            FileLock.lock(lock, wait=False)
            current = path.lstat()
            if (
                not os.path.samestat(scanned, current)
                or current.st_size != scanned.st_size
                or current.st_mtime_ns != scanned.st_mtime_ns
            ):
                return 0
            path.unlink()
            return current.st_size
    except OSError:
        return 0


def prune_logs(directory: Path) -> int:
    """Remove the oldest closed component archives until the diagnostics budget fits.

    Args:
        directory: The managed logs directory, including trace storage.

    Returns:
        The number of bytes still over budget after pruning.
    """
    total = 0
    archives: list[tuple[int, Path, str, os.stat_result]] = []
    for folder, _, names in os.walk(directory):
        for name in names:
            path = Path(folder) / name
            try:
                info = path.lstat()
            except OSError:
                continue
            if not S_ISREG(info.st_mode):
                continue
            total += info.st_size
            match = _CLOSED_LOG.fullmatch(name)
            if path.parent == directory and match is not None:
                archives.append((info.st_mtime_ns, path, match[1], info))
    for _, path, component, info in sorted(archives):
        if total <= DIAGNOSTICS_MAX_BYTES:
            break
        total -= _remove_closed_log(path, component, info)
    return max(0, total - DIAGNOSTICS_MAX_BYTES)


class LogFileSink:
    """Appends whole lines to one component's file and rotates it at 10 MiB.

    Each process opens with `O_APPEND`; the rotating process holds an advisory lock on
    `<component>.lock`; a process that did not rotate notices the new inode within a second and
    reopens. `.1.log` stays plain until the next rotation, which compresses it.
    """

    def __init__(
        self,
        directory: Path,
        component: str,
        max_bytes: int = MAX_BYTES,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Set the sink up; the file is opened on the first write.

        Args:
            directory: The `logs/` directory.
            component: The component name.
            max_bytes: The size at which the file rotates.
            clock: Wall clock, for the once-a-second inode check and the age rule.
        """
        self.directory = Path(directory)
        self.component = component
        self.max_bytes = max_bytes
        self.clock = clock
        self.path = self.directory / f"{component}.log"
        self._fd: int | None = None
        self._identity: tuple[int, int] | None = None
        self._checked = 0.0
        self._rotation_tried: float | None = None

    def _open_windows(self, access: int = WIN_APPEND_ACCESS, mode: int = WIN_OPEN_ALWAYS) -> int:
        from ctypes import wintypes

        assert msvcrt is not None
        win_dll = ctypes.WinDLL  # type: ignore[attr-defined]
        k32: ctypes.CDLL = win_dll("kernel32", use_last_error=True)
        k32.CreateFileW.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        k32.CreateFileW.restype = wintypes.HANDLE
        handle = k32.CreateFileW(
            str(self.path),
            access,
            WIN_SHARE_ALL,
            None,
            mode,
            WIN_ATTR_NORMAL,
            None,
        )
        invalid = ctypes.c_void_p(-1).value
        if not handle or handle == invalid:
            code = ctypes.get_last_error()  # type: ignore[attr-defined]
            kind = PermissionError if code in WIN_REFUSED else OSError
            raise kind(code, f"CreateFileW failed: {self.path}")
        open_osf = msvcrt.open_osfhandle  # type: ignore[attr-defined]
        return int(open_osf(handle, os.O_WRONLY | os.O_APPEND | getattr(os, "O_BINARY", 0)))

    def _open(self) -> None:
        self.close()
        self.directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd = (
            self._open_windows()
            if os.name == WINDOWS_OS_NAME
            else os.open(
                self.path,
                os.O_WRONLY
                | os.O_APPEND
                | os.O_CREAT
                | getattr(os, "O_BINARY", 0)
                | getattr(os, "O_CLOEXEC", 0),
                0o600,
            )
        )
        stat = os.fstat(fd)
        self._fd, self._identity = fd, (stat.st_dev, stat.st_ino)
        self._checked = self.clock()

    def close(self) -> None:
        """Close the open file."""
        if self._fd is not None:
            try:
                os.close(self._fd)
            finally:
                self._fd = None

    def _current(self) -> bool:
        try:
            stat = Path(self.path).stat()
        except OSError:
            return False
        return (stat.st_dev, stat.st_ino) == self._identity

    def write(self, line: str) -> None:
        """Write one line with one `write` call; raises OSError when the disk refuses.

        Args:
            line: The line without its newline.
        """
        now = self.clock()
        if self._fd is None:
            self._open()
        elif now - self._checked >= REOPEN_CHECK_S:
            if self._current():
                self._checked = now
            else:
                self._open()
        assert self._fd is not None
        os.write(self._fd, (line + "\n").encode("utf-8", "replace"))
        # A rotation that was delayed is tried again after a second, not at every line.
        tried = self._rotation_tried
        waits = tried is not None and 0 <= now - tried < REOPEN_CHECK_S
        if os.fstat(self._fd).st_size >= self.max_bytes and not waits:
            self._rotation_tried = now
            if self.rotate():
                self._rotation_tried = None

    def _own(self, suffix: str) -> Path:
        return self.directory / f"{self.component}.{suffix}"

    def _size(self) -> int:
        try:
            return self.path.stat().st_size
        except OSError:
            return 0

    def rotate(self) -> bool:
        """Rotate under the lock; return whether this process did it.

        False too while the live file cannot be moved, which a reader on Windows can cause, and while
        the new archive cannot be put in place: it is kept and tried again.
        """
        lock_fd = os.open(self.directory / f"{self.component}.lock", os.O_RDWR | os.O_CREAT, 0o600)
        with os.fdopen(lock_fd, "r+b") as lock:
            # On Windows this locks the first byte; the Rust sink locks the whole file, so they exclude each other.
            try:
                FileLock.lock(lock, wait=False)
            except OSError:
                self._open()
                return False
            try:
                if not self._own("rotation.pending").exists() and self._size() < self.max_bytes:
                    self._open()  # another process rotated first, or the file is gone
                    return False
                if os.name == WINDOWS_OS_NAME:
                    self.close()
                delayed = self._shift()
                self._open()
                return not delayed and not self._own("rotation.pending").exists()
            finally:
                FileLock.unlock(lock)

    def _shift_archives(self) -> None:
        for number in range(KEEP_FILES - 2, 1, -1):
            with suppress(FileNotFoundError):
                self._own(f"{number}.log.gz").replace(self._own(f"{number + 1}.log.gz"))

    def _stage_and_move_live(self, pending: Path) -> bool:
        if os.name != WINDOWS_OS_NAME or not self._own("1.log").exists():
            return self._stage_and_rename(pending)
        # Opened as a rename does, before the previous log is compressed, and kept until the live one has
        # its new name: a reader that does not share this is refused meanwhile (tracker #6601).
        try:
            held = self._open_windows(WIN_DELETE_ACCESS, WIN_OPEN_EXISTING)
        except PermissionError:
            return True
        try:
            return self._stage_and_rename(pending)
        finally:
            os.close(held)

    def _stage_and_rename(self, pending: Path) -> bool:
        """Compress the previous log, then move the live one; True while a reader keeps that in place."""
        plain = self._own("1.log")
        temporary = self._own("2.log.gz.tmp")
        has_plain = plain.exists()
        if has_plain:
            try:
                self._compress(plain, temporary)
                temporary.replace(pending)
            finally:
                with suppress(OSError):
                    temporary.unlink(missing_ok=True)
        try:
            self.path.replace(plain)
        except OSError as error:
            if has_plain:
                with suppress(OSError):
                    pending.unlink()
            if isinstance(error, PermissionError):
                return True
            raise
        return False

    @staticmethod
    def _source_name(file: IO[bytes]) -> str:
        """What an archive says about the file it is made of, in its gzip header; the Rust sink does the same.

        The next log that gets the name `.1.log` is another file, whatever it holds. Empty where the
        filesystem has no file numbers.
        """
        number = os.fstat(file.fileno()).st_ino
        return f"source-{number}" if number else ""

    def _compress(self, plain: Path, archive: Path) -> None:
        with plain.open("rb") as source:
            # gzip writes the name of the file object into the header: here the source's.
            name = self._source_name(source) or archive.name
            with (
                open(name, "wb", opener=lambda _, flags: os.open(archive, flags, 0o666)) as file,
                gzip.open(file, "wb") as out,
            ):
                shutil.copyfileobj(source, out, length=1 << 20)

    def _discard_pending(self, pending: Path) -> bool:
        """A damaged archive or a copy of the log still at .1.log takes no retention slot."""
        with ExitStack() as stack:
            try:
                plain = stack.enter_context(self._own("1.log").open("rb"))
            except FileNotFoundError:
                plain = None
            file = stack.enter_context(pending.open("rb"))
            name = self._source_name(plain).encode() if plain is not None else b""
            head = file.read(GZIP_NAME_AT + len(name) + 1)
            if not head.startswith(b"\x1f\x8b"):
                return True  # gzip also accepts a zero-byte file as end of input
            file.seek(0)
            archive = stack.enter_context(gzip.open(file))
            same = plain is not None
            while True:
                try:
                    kept = archive.read(1 << 20)
                except (gzip.BadGzipFile, EOFError, zlib.error):
                    return True
                if not kept:
                    break
                if same and plain is not None and plain.read(len(kept)) != kept:
                    same = False
            return (
                same
                and bool(name)
                and head[3:4] == bytes([GZIP_NAME_ONLY])
                and head[GZIP_NAME_AT:] == name + b"\0"
            )

    def _shift(self) -> bool:
        """Move the files up by one; True while another handle delays that."""
        pending = self._own("rotation.pending")
        second = self._own("2.log.gz")
        # An unfinished archive or a copy left before the live rename takes no slot (tracker #6601).
        # While another handle keeps it from being removed, nothing is shifted.
        if pending.exists() and self._discard_pending(pending):
            try:
                pending.unlink()
            except PermissionError:
                return True
            if self._size() < self.max_bytes:
                return True
        recovering = pending.exists()
        if not recovering and self._stage_and_move_live(pending):
            return True
        # After the live rename, the pending archive is the only copy of the previous log. One that
        # cannot be put in place (a reader holds it on Windows) only delays the rotation.
        with suppress(OSError):
            if not recovering or second.exists():
                self._shift_archives()
            if pending.exists():
                pending.replace(second)
        cutoff = self.clock() - MAX_AGE_S
        for old in self.directory.glob(f"{self.component}.[0-9]*"):
            try:
                if old.stat().st_mtime < cutoff:
                    old.unlink()
            except OSError:
                continue
        return False
