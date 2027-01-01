"""Advisory whole-file locks that import on every platform: `fcntl` on POSIX, `msvcrt` on Windows."""

import contextlib
import errno
import os
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from typing import IO, Any, Final

try:  # POSIX only
    import fcntl
except ImportError:  # Windows
    fcntl = None  # type: ignore[assignment]

try:  # Windows only
    import msvcrt
except ImportError:  # POSIX
    msvcrt = None  # type: ignore[assignment]


# The lock files each thread holds through `FileLock.holding`.
_HELD: Final[threading.local] = threading.local()
# What Windows answers for a region another handle has locked; `LK_LOCK` gives up with the second.
HELD: Final[tuple[int | None, ...]] = (errno.EACCES, errno.EDEADLK, None)
# How often a wait with an end asks again.
POLL_S: Final[float] = 0.05


class FileLock:
    """Locks and unlocks an open file; imported by code that must load on Windows too.

    A node still runs only on Linux, but the client build imports every package, so the
    module-level `import fcntl` of the callers moved here. On a platform with neither module
    the calls raise a `RuntimeError` that says so.
    """

    @classmethod
    def lock(cls, handle: IO[Any], wait: bool = True) -> None:
        """Takes an exclusive lock on the file.

        Args:
            handle: An open file.
            wait: Block until the lock is free; when False raise `BlockingIOError` if it is held.

        Raises:
            BlockingIOError: `wait` is False and another process holds the lock. Windows has one
                answer for that and for a file it denies, so a caller that asks again needs an end.
            OSError: The file cannot be locked at all.
            RuntimeError: The platform has neither `fcntl` nor `msvcrt`.
        """
        if fcntl is not None:
            fcntl.flock(handle, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
            return
        if msvcrt is None:
            raise RuntimeError("file locking needs fcntl (POSIX) or msvcrt (Windows)")
        mode = msvcrt.LK_LOCK if wait else msvcrt.LK_NBLCK
        while True:
            try:
                handle.seek(0)
                msvcrt.locking(handle.fileno(), mode, 1)
                return
            except OSError as error:
                if not wait and error.errno in HELD:
                    raise BlockingIOError(errno.EWOULDBLOCK, str(error)) from error
                # LK_LOCK waits in the CRT, but gives up after ten attempts.
                if not wait or error.errno != errno.EDEADLK:
                    raise

    @classmethod
    @contextlib.contextmanager
    def holding(
        cls, path: Path, *, shared: bool = False, wait_s: float | None = None
    ) -> Iterator[None]:
        """Holds the lock file at `path` while the block runs, waiting for it first.

        The thread that holds it may take it again, so code that holds a file's lock can call the
        file's own writer. Any other thread or process waits. The lock file stays.

        Args:
            path: The lock file, made when missing; its folder must exist.
            shared: The folder may be on a network share, where only a file opened for writing
                can be locked.
            wait_s: How long to wait for it; None waits until it is free.

        Raises:
            BlockingIOError: It was still held after `wait_s`.
            OSError: The lock file cannot be opened.
        """
        held: set[Path] = vars(_HELD).setdefault("paths", set())
        key = path.resolve()
        if key in held:
            yield
            return
        # On this machine's own disk reading is enough to lock it.
        access = os.O_RDWR if shared else os.O_RDONLY
        descriptor = os.open(path, access | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0), 0o600)
        with os.fdopen(descriptor, "rb") as handle:
            if hasattr(os, "geteuid") and os.geteuid() == 0:
                # Made by root in another account's folder, it must not shut that account out.
                folder = path.parent.stat()
                os.fchown(handle.fileno(), folder.st_uid, folder.st_gid)
            cls._lock_within(handle, wait_s)
            held.add(key)
            try:
                yield
            finally:
                held.discard(key)

    @classmethod
    def _lock_within(cls, handle: IO[Any], wait_s: float | None) -> None:
        """Takes the lock as `lock` does, but gives up after `wait_s` seconds."""
        if wait_s is None:
            cls.lock(handle)
            return
        deadline = time.monotonic() + wait_s
        while True:
            try:
                cls.lock(handle, wait=False)
                return
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise
            time.sleep(POLL_S)

    @classmethod
    def unlock(cls, handle: IO[Any]) -> None:
        """Releases the lock taken by `lock`.

        Args:
            handle: The file that was locked.

        Raises:
            RuntimeError: The platform has neither `fcntl` nor `msvcrt`.
        """
        if fcntl is not None:
            fcntl.flock(handle, fcntl.LOCK_UN)
            return
        if msvcrt is None:
            raise RuntimeError("file locking needs fcntl (POSIX) or msvcrt (Windows)")
        handle.seek(0)
        msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
