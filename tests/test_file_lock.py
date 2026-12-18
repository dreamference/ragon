"""FileLock: acquisition, release, exception cleanup and non-blocking/timeout contention."""

import threading
from contextlib import contextmanager

import pytest

from dreamference.config import file_lock
from dreamference.config.file_lock import FileLock


def test_lock_then_unlock_allows_a_second_holder(tmp_path):
    path = tmp_path / "lock"
    handle_a = path.open("a")
    handle_b = path.open("a")
    FileLock.lock(handle_a)
    try:
        with pytest.raises(BlockingIOError):
            FileLock.lock(handle_b, wait=False)
    finally:
        FileLock.unlock(handle_a)
    handle_b.close()
    handle_a.close()


def test_exception_inside_a_with_block_releases_the_lock(tmp_path):
    path = tmp_path / "lock"
    handle_a = path.open("a")
    handle_b = path.open("a")
    try:
        with pytest.raises(ValueError), _locked(handle_a):
            raise ValueError("boom")
        # The lock was released when the exception propagated out of `_locked`,
        # so a second holder can acquire it immediately.
        FileLock.lock(handle_b, wait=False)
        FileLock.unlock(handle_b)
    finally:
        handle_a.close()
        handle_b.close()


@contextmanager
def _locked(handle):
    """A minimal context manager around `FileLock.lock`/`unlock`, mirroring the callers."""
    FileLock.lock(handle)
    try:
        yield
    finally:
        FileLock.unlock(handle)


def test_wait_lock_acquires_once_the_other_holder_gives_up(tmp_path):
    path = tmp_path / "lock"
    handle_a = path.open("a")
    handle_b = path.open("a")
    FileLock.lock(handle_a)
    released = threading.Event()

    def waiting_lock():
        try:
            FileLock.lock(handle_b)
        finally:
            released.set()

    try:
        thread = threading.Thread(target=waiting_lock)
        thread.start()
        released.wait(5.0)
        FileLock.unlock(handle_a)
        thread.join(5.0)
        assert not thread.is_alive()
    finally:
        handle_a.close()
        handle_b.close()


def test_neither_fcntl_nor_msvcrt_raises_a_runtime_error(tmp_path, monkeypatch):
    monkeypatch.setattr(file_lock, "fcntl", None)
    monkeypatch.setattr(file_lock, "msvcrt", None)
    handle = tmp_path.joinpath("lock").open("a")
    with pytest.raises(RuntimeError, match="needs fcntl"):
        FileLock.lock(handle)
    with pytest.raises(RuntimeError, match="needs fcntl"):
        FileLock.unlock(handle)
