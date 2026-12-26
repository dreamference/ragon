"""Unit tests for `dreamference.config.file_lock.FileLock`."""

import contextlib
import errno
import threading
import types
from collections.abc import Iterator
from pathlib import Path
from typing import IO

import pytest

import dreamference.config.file_lock as file_lock_module
from dreamference.config.file_lock import FileLock


@contextlib.contextmanager
def _locked_handle(path: Path) -> Iterator[IO[str]]:
    with path.open("a", encoding="utf-8") as handle:
        FileLock.lock(handle)
        try:
            yield handle
        finally:
            FileLock.unlock(handle)


def test_lock_acquires_exclusively_and_unlock_releases_for_reacquisition(tmp_path: Path) -> None:
    lock_path = tmp_path / "service.lock"
    with (
        lock_path.open("a", encoding="utf-8") as first,
        lock_path.open("a", encoding="utf-8") as second,
    ):
        FileLock.lock(first)
        try:
            with pytest.raises(BlockingIOError) as held:
                FileLock.lock(second, wait=False)
            assert held.value.errno == errno.EWOULDBLOCK
        finally:
            FileLock.unlock(first)

        FileLock.lock(second, wait=False)
        try:
            with pytest.raises(BlockingIOError):
                FileLock.lock(first, wait=False)
        finally:
            FileLock.unlock(second)

        FileLock.lock(first, wait=False)
        FileLock.unlock(first)


def test_context_manager_cleanup_releases_lock_when_body_raises(tmp_path: Path) -> None:
    lock_path = tmp_path / "cleanup.lock"
    with lock_path.open("a", encoding="utf-8") as contender:
        with (
            pytest.raises(ValueError, match="abort in critical section"),
            _locked_handle(lock_path) as active,
        ):
            active.write("in-flight\n")
            active.flush()
            with pytest.raises(BlockingIOError):
                FileLock.lock(contender, wait=False)
            raise ValueError("abort in critical section")

        FileLock.lock(contender, wait=False)
        FileLock.unlock(contender)


def test_closing_file_context_on_exception_releases_kernel_lock(tmp_path: Path) -> None:
    lock_path = tmp_path / "close-cleanup.lock"
    with (
        pytest.raises(RuntimeError, match="unhandled failure"),
        lock_path.open("a", encoding="utf-8") as handle,
    ):
        FileLock.lock(handle)
        raise RuntimeError("unhandled failure")

    with lock_path.open("a", encoding="utf-8") as contender:
        FileLock.lock(contender, wait=False)
        FileLock.unlock(contender)


def test_blocking_wait_contends_until_holder_unlocks(tmp_path: Path) -> None:
    lock_path = tmp_path / "contention.lock"
    started = threading.Event()
    acquired = threading.Event()
    release_worker = threading.Event()
    errors: list[OSError | RuntimeError] = []

    def acquire_when_free(handle: IO[str]) -> None:
        started.set()
        try:
            FileLock.lock(handle)
        except (OSError, RuntimeError) as error:
            errors.append(error)
            return
        try:
            acquired.set()
            release_worker.wait(2.0)
        finally:
            FileLock.unlock(handle)

    with (
        lock_path.open("a", encoding="utf-8") as first,
        lock_path.open("a", encoding="utf-8") as second,
    ):
        FileLock.lock(first)
        first_locked = True
        worker = threading.Thread(target=acquire_when_free, args=(second,))
        worker.start()
        try:
            assert started.wait(1.0)
            assert not acquired.wait(0.05)
            assert errors == []

            FileLock.unlock(first)
            first_locked = False

            assert acquired.wait(2.0)
            with pytest.raises(BlockingIOError):
                FileLock.lock(first, wait=False)
        finally:
            if first_locked:
                FileLock.unlock(first)
            release_worker.set()
            worker.join(2.0)

        assert not worker.is_alive()
        assert errors == []
        FileLock.lock(first, wait=False)
        FileLock.unlock(first)


def test_missing_backends_raise_runtime_error(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(file_lock_module, "fcntl", None)
    monkeypatch.setattr(file_lock_module, "msvcrt", None)
    expected = r"file locking needs fcntl \(POSIX\) or msvcrt \(Windows\)"

    with (tmp_path / "unsupported.lock").open("a", encoding="utf-8") as handle:
        with pytest.raises(RuntimeError, match=expected):
            FileLock.lock(handle)
        with pytest.raises(RuntimeError, match=expected):
            FileLock.lock(handle, wait=False)
        with pytest.raises(RuntimeError, match=expected):
            FileLock.unlock(handle)


def test_msvcrt_fallback_seeks_to_zero_and_passes_lock_modes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls: list[tuple[int, int, int, int]] = []
    lock_path = tmp_path / "windows.lock"

    with lock_path.open("w+", encoding="utf-8") as handle:

        def fake_locking(fd: int, mode: int, nbytes: int) -> None:
            calls.append((fd, mode, nbytes, handle.tell()))

        fake_msvcrt = types.SimpleNamespace(
            LK_LOCK=1,
            LK_NBLCK=2,
            LK_UNLCK=0,
            locking=fake_locking,
        )
        monkeypatch.setattr(file_lock_module, "fcntl", None)
        monkeypatch.setattr(file_lock_module, "msvcrt", fake_msvcrt)

        handle.write("payload")
        FileLock.lock(handle)
        handle.seek(4)
        FileLock.lock(handle, wait=False)
        handle.seek(3)
        FileLock.unlock(handle)

        fd = handle.fileno()
        assert calls == [
            (fd, 1, 1, 0),
            (fd, 2, 1, 0),
            (fd, 0, 1, 0),
        ]


def test_msvcrt_fallback_translates_oserror_only_when_nonblocking(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    underlying = OSError(errno.EACCES, "lock region held")

    def failing_locking(_fd: int, _mode: int, _nbytes: int) -> None:
        raise underlying

    fake_msvcrt = types.SimpleNamespace(
        LK_LOCK=1,
        LK_NBLCK=2,
        LK_UNLCK=0,
        locking=failing_locking,
    )
    monkeypatch.setattr(file_lock_module, "fcntl", None)
    monkeypatch.setattr(file_lock_module, "msvcrt", fake_msvcrt)

    with (tmp_path / "windows-error.lock").open("w+", encoding="utf-8") as handle:
        with pytest.raises(BlockingIOError, match="lock region held") as nonblocking_exc:
            FileLock.lock(handle, wait=False)
        assert nonblocking_exc.value.__cause__ is underlying
        assert nonblocking_exc.value.errno == errno.EWOULDBLOCK

        with pytest.raises(OSError, match="lock region held") as blocking_exc:
            FileLock.lock(handle, wait=True)
        assert blocking_exc.value is underlying
        assert not isinstance(blocking_exc.value, BlockingIOError)


def test_file_lock_windows_wait_retries_after_crt_timeout(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    attempts = 0

    def wait_for_lock(fd: int, mode: int, nbytes: int) -> None:
        nonlocal attempts
        assert (fd, mode, nbytes, handle.tell()) == (handle.fileno(), 1, 1, 0)
        attempts += 1
        if attempts < 3:
            raise OSError(errno.EDEADLK, "Windows lock wait expired")

    monkeypatch.setattr(file_lock_module, "fcntl", None)
    monkeypatch.setattr(
        file_lock_module,
        "msvcrt",
        types.SimpleNamespace(LK_LOCK=1, LK_NBLCK=2, locking=wait_for_lock),
    )
    with (tmp_path / "windows-wait.lock").open("w+", encoding="utf-8") as handle:
        FileLock.lock(handle)
    assert attempts == 3


@pytest.mark.parametrize(
    ("number", "held"), [(errno.EACCES, True), (errno.EDEADLK, True), (errno.EIO, False)]
)
def test_only_windows_answer_for_a_held_lock_reads_as_contention(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, number: int, held: bool
) -> None:
    """ragon-tracker#1706: a drive that cannot lock at all is not another holder."""

    def locking(_fileno: int, _mode: int, _length: int) -> None:
        raise OSError(number, "refused")

    fake = types.SimpleNamespace(LK_UNLCK=0, LK_LOCK=1, LK_NBLCK=2, locking=locking)
    monkeypatch.setattr(file_lock_module, "fcntl", None)
    monkeypatch.setattr(file_lock_module, "msvcrt", fake)
    with (
        (tmp_path / "service.lock").open("a", encoding="utf-8") as handle,
        pytest.raises(OSError, match="refused") as raised,
    ):
        FileLock.lock(handle, wait=False)
    assert isinstance(raised.value, BlockingIOError) is held
