"""FileLock: acquisition, release, exception cleanup and contention behaviour."""

import contextlib
import errno
import threading
import time

import pytest

from dreamference.config.file_lock import FileLock


def test_lock_is_exclusive_and_released_by_unlock(tmp_path):
    """A locked file refuses a second holder, and the lock goes away when it is released."""
    path = tmp_path / "lock"
    first = path.open("a")
    second = path.open("a")
    try:
        FileLock.lock(first)
        try:
            with pytest.raises(BlockingIOError) as held:
                FileLock.lock(second, wait=False)
        finally:
            FileLock.unlock(first)
        assert held.value.errno == errno.EWOULDBLOCK
        FileLock.lock(second)
        FileLock.unlock(second)
    finally:
        first.close()
        second.close()


def test_unlock_is_released_even_when_the_body_raises(tmp_path):
    """A lock taken at entry of a context manager is released when the body raises."""
    path = tmp_path / "lock"

    @contextlib.contextmanager
    def held(handle):
        FileLock.lock(handle)
        try:
            yield
        finally:
            FileLock.unlock(handle)

    with path.open("a") as first, path.open("a") as second:
        with pytest.raises(RuntimeError, match="boom"), held(first):
            raise RuntimeError("boom")
        FileLock.lock(second, wait=False)
        FileLock.unlock(second)


def test_lock_wait_releases_as_soon_as_the_holder_unlocks(tmp_path):
    """A blocking acquisition starts only after the lock is released, not when it is blocked."""
    path = tmp_path / "lock"
    with path.open("a") as first, path.open("a") as second:
        FileLock.lock(first)
        acquired = threading.Event()
        errors = []

        def waiting_lock():
            try:
                FileLock.lock(second)
            except BlockingIOError as error:
                errors.append(error)
            else:
                acquired.set()

        thread = threading.Thread(target=waiting_lock)
        thread.start()
        deadline = time.monotonic() + 0.5
        while not acquired.is_set() and time.monotonic() < deadline:
            time.sleep(0.01)
        FileLock.unlock(first)
        thread.join(2.0)
        assert errors == []
        assert not thread.is_alive()
        assert acquired.is_set()
        FileLock.unlock(second)
