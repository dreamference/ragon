"""Pass 3 gap tests for 0.9.11: Windows lock fallbacks, binary lookup, stdin pump."""

from __future__ import annotations

import asyncio
import errno
import io
import sys
import types
from pathlib import Path
from unittest import mock

import pytest

from dreamference.config import file_lock
from dreamference.config.file_lock import FileLock
from dreamference.mcp_server import code_index_search, mcp_server
from dreamference.mcp_server.code_index_search import CodeIndexSearch
from dreamference.mcp_server.web_tools import WebTools
from dreamference.swe_bench.swe_bench_issue_gate import SweBenchIssueGate


class FakeMsvcrt:
    LK_LOCK = 1
    LK_NBLCK = 2
    LK_UNLCK = 0

    def __init__(self, fail: bool = False) -> None:
        self.fail = fail
        self.calls: list[tuple[int, int]] = []

    def locking(self, fileno: int, mode: int, nbytes: int) -> None:
        self.calls.append((mode, nbytes))
        if self.fail:
            raise OSError(errno.EACCES, "locked")


def _handle(tmp_path: Path):
    return (tmp_path / "f").open("a+")


def test_file_lock_without_fcntl_non_blocking_raises_blocking_io_with_errno(tmp_path) -> None:
    fake = FakeMsvcrt(fail=True)
    with (
        mock.patch.object(file_lock, "fcntl", None),
        mock.patch.object(file_lock, "msvcrt", fake),
        _handle(tmp_path) as handle,
        pytest.raises(BlockingIOError) as caught,
    ):
        FileLock.lock(handle, wait=False)
    assert caught.value.errno == errno.EWOULDBLOCK
    assert fake.calls == [(FakeMsvcrt.LK_NBLCK, 1)]


def test_file_lock_without_fcntl_blocking_reraises_the_original_error(tmp_path) -> None:
    fake = FakeMsvcrt(fail=True)
    with (
        mock.patch.object(file_lock, "fcntl", None),
        mock.patch.object(file_lock, "msvcrt", fake),
        _handle(tmp_path) as handle,
        pytest.raises(OSError) as caught,
    ):
        FileLock.lock(handle, wait=True)
    assert not isinstance(caught.value, BlockingIOError)
    assert fake.calls == [(FakeMsvcrt.LK_LOCK, 1)]


def test_file_lock_with_neither_module_is_a_runtime_error(tmp_path) -> None:
    with (
        mock.patch.object(file_lock, "fcntl", None),
        mock.patch.object(file_lock, "msvcrt", None),
        _handle(tmp_path) as handle,
        pytest.raises(RuntimeError),
    ):
        FileLock.lock(handle)


def test_issue_gate_lock_file_uses_msvcrt_on_nt(tmp_path) -> None:
    fake = FakeMsvcrt()
    with (
        mock.patch("os.name", "nt"),
        mock.patch.dict("sys.modules", {"msvcrt": fake}),
        _handle(tmp_path) as handle,
    ):
        SweBenchIssueGate._lock_file(handle, True)
        SweBenchIssueGate._lock_file(handle, False)
    assert fake.calls == [(FakeMsvcrt.LK_LOCK, 1), (FakeMsvcrt.LK_UNLCK, 1)]


def test_code_index_executable_on_windows_prefers_exe_then_cmd(tmp_path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    with (
        mock.patch.object(code_index_search, "INSTALL_DIR", str(tmp_path)),
        mock.patch.object(code_index_search, "os", types.SimpleNamespace(name="nt")),
    ):
        assert CodeIndexSearch.executable() is None
        (bin_dir / "ragon-code.cmd").write_text("")
        assert CodeIndexSearch.executable() == str(bin_dir / "ragon-code.cmd")
        (bin_dir / "ragon-code.exe").write_text("")
        assert CodeIndexSearch.executable() == str(bin_dir / "ragon-code.exe")


@pytest.mark.skipif(sys.platform == "win32", reason="Windows chmod cannot toggle the execute bit")
def test_code_index_executable_on_posix_ignores_windows_names(tmp_path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "ragon-code.exe").write_text("")
    with mock.patch.object(code_index_search, "INSTALL_DIR", str(tmp_path)):
        assert CodeIndexSearch.executable() is None
        plain = bin_dir / "ragon-code"
        plain.write_text("")
        assert CodeIndexSearch.executable() is None  # not executable
        plain.chmod(0o755)
        assert CodeIndexSearch.executable() == str(plain)


def test_web_tools_binary_is_found_in_a_known_directory(tmp_path) -> None:
    exe = tmp_path / "ragon-search"
    exe.write_text("#!/bin/sh\n")
    exe.chmod(0o755)
    with (
        mock.patch("shutil.which", side_effect=lambda n, path=None: str(exe) if path else None),
        mock.patch("dreamference.mcp_server.web_tools.BINARY_DIRS", (str(tmp_path),)),
    ):
        assert WebTools._binary("ragon-search") == str(exe)


def test_web_tools_binary_falls_back_to_a_plain_file_and_then_none(tmp_path) -> None:
    with (
        mock.patch("shutil.which", return_value=None),
        mock.patch("dreamference.mcp_server.web_tools.BINARY_DIRS", (str(tmp_path),)),
    ):
        assert WebTools._binary("ragon-fetch") is None
        (tmp_path / "ragon-fetch").write_text("")
        assert WebTools._binary("ragon-fetch") == str(tmp_path / "ragon-fetch")


class _Reader:
    def __init__(self) -> None:
        self.data: list[bytes] = []
        self.eof = False

    def feed_data(self, data: bytes) -> None:
        self.data.append(data)

    def feed_eof(self) -> None:
        self.eof = True


class _Loop:
    def call_soon_threadsafe(self, fn, *args) -> None:
        fn(*args)


def test_stdin_pump_forwards_chunks_and_ends_with_eof() -> None:
    reader = _Reader()
    mcp_server._pump_stdin_to_reader(io.BytesIO(b"abc"), _Loop(), reader)  # type: ignore[arg-type]
    assert b"".join(reader.data) == b"abc"
    assert reader.eof


def test_stdin_pump_encodes_text_with_surrogateescape() -> None:
    reader = _Reader()
    mcp_server._pump_stdin_to_reader(io.StringIO("h\udcffi"), _Loop(), reader)  # type: ignore[arg-type]
    assert b"".join(reader.data) == b"h\xffi"
    assert reader.eof


def test_stdin_pump_signals_eof_when_the_pipe_breaks() -> None:
    class Broken:
        def read(self, _n: int) -> bytes:
            raise OSError(errno.EPIPE, "broken")

    reader = _Reader()
    mcp_server._pump_stdin_to_reader(Broken(), _Loop(), reader)  # type: ignore[arg-type]
    assert reader.data == []
    assert reader.eof


def test_connect_stdin_reader_on_nt_starts_a_daemon_pump_thread() -> None:
    started: list[dict] = []

    class FakeThread:
        def __init__(self, **kw) -> None:
            started.append(kw)

        def start(self) -> None:
            pass

    async def go():
        loop = asyncio.get_running_loop()
        with (
            mock.patch("os.name", "nt"),
            mock.patch.object(mcp_server.threading, "Thread", FakeThread),
        ):
            return await mcp_server.MCPServer._connect_stdin_reader(loop)

    assert isinstance(asyncio.run(go()), asyncio.StreamReader)
    assert started[0]["daemon"] is True
    assert started[0]["target"] is mcp_server._pump_stdin_to_reader
