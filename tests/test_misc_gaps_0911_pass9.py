"""Code paths of the benchmark, the log sink and the MCP server that only other hosts reach.

The container user without a POSIX uid, the Windows scratch listing's link handling, the log
sink's Windows open, and the fallbacks of the Windows stdin pump.
"""

import asyncio
import ctypes
import os
import types
from pathlib import Path

import pytest

from dreamference.config import log_file_sink
from dreamference.config.log_file_sink import LogFileSink
from dreamference.mcp_server import mcp_server
from dreamference.swe_bench import SweBenchRunStore, swe_bench_scratch
from dreamference.swe_bench.swe_bench_scratch import SweBenchScratch
from tests.test_swe_bench import (
    _bench_clock,  # noqa: F401
    run,
)
from tests.test_swe_bench import bench as swe_bench_machine  # noqa: F401


@pytest.fixture
def bench(request):
    return request.getfixturevalue("swe_bench_machine")


def test_a_host_without_a_posix_uid_starts_the_task_container_with_no_user_flag(bench, monkeypatch):
    monkeypatch.delattr(os, "getuid", raising=False)
    run(bench, instances=["acme__widget-1"])
    created = next(call for call in bench["docker"].calls if call[0] == "run")
    assert "--user" not in created
    assert SweBenchRunStore("r1").state("acme__widget-1")["status"] != "error"


def _windows_listing(monkeypatch, root: Path, relative: str, pattern: str, recursive: bool):
    monkeypatch.setattr(os, "name", "nt")
    return SweBenchScratch._files_windows(root, relative, pattern, recursive)


def test_windows_listing_matches_by_pattern_and_honours_non_recursive(tmp_path, monkeypatch):
    (tmp_path / "d" / "sub").mkdir(parents=True)
    (tmp_path / "d" / "a.py").write_text("x")
    (tmp_path / "d" / "b.txt").write_text("x")
    (tmp_path / "d" / "sub" / "c.py").write_text("x")
    flat = _windows_listing(monkeypatch, tmp_path, "d", "*.py", False)
    deep = _windows_listing(monkeypatch, tmp_path, "d", "*.py", True)
    assert flat == ["d/a.py"]
    assert deep == ["d/a.py", "d/sub/c.py"]


@pytest.mark.xfail(strict=True, raises=TypeError, reason="bug #7173: scandir leaks into cleanup")
def test_windows_listing_skips_junctions_and_a_symlinked_directory(tmp_path, monkeypatch):
    (tmp_path / "d" / "real").mkdir(parents=True)
    (tmp_path / "d" / "real" / "in.py").write_text("x")
    (tmp_path / "outside").mkdir()
    (tmp_path / "outside" / "secret.py").write_text("x")
    (tmp_path / "d" / "ln").symlink_to(tmp_path / "outside", target_is_directory=True)
    (tmp_path / "d" / "jn").mkdir()
    (tmp_path / "d" / "jn" / "hidden.py").write_text("x")
    real_scandir = os.scandir

    def fake_scandir(path):
        return _Entries(list(real_scandir(path)))

    class _Entry:
        def __init__(self, entry):
            self._entry = entry
            self.name, self.path = entry.name, entry.path

        def is_dir(self):
            return self._entry.is_dir()

        def is_symlink(self):
            return self._entry.is_symlink()

    class _Entries:
        def __init__(self, entries):
            self._entries = [_Entry(e) for e in entries]

        def __enter__(self):
            return iter(self._entries)

        def __exit__(self, *exc):
            return False

    monkeypatch.setattr(os, "scandir", fake_scandir)
    monkeypatch.setattr(swe_bench_scratch, "is_junction", lambda path: Path(path).name == "jn")
    with monkeypatch.context() as platform:
        found = _windows_listing(platform, tmp_path, "d", "*.py", True)
    assert found == ["d/real/in.py"]

    # Windows shutil consumes the scandir object itself as an iterator during cleanup.
    scan = os.scandir(tmp_path)
    with scan:
        next(scan)


def test_windows_listing_treats_a_dangling_link_as_a_file(tmp_path, monkeypatch):
    (tmp_path / "d").mkdir()
    (tmp_path / "d" / "gone.py").symlink_to(tmp_path / "nowhere.py")
    assert _windows_listing(monkeypatch, tmp_path, "d", "*.py", True) == ["d/gone.py"]


def test_is_entry_directory_falls_back_to_the_link_state_when_is_dir_fails():
    class Broken:
        path = "gone"

        def __init__(self, link):
            self.link = link

        def is_dir(self):
            raise OSError("cannot stat")

        def is_symlink(self):
            return self.link

    assert SweBenchScratch._is_entry_directory(Broken(False)) is True
    assert SweBenchScratch._is_entry_directory(Broken(True)) is False


def _fake_kernel32(handle):
    calls = []

    class Fn:
        argtypes = None
        restype = None

        def __call__(self, *args):
            calls.append(args)
            return handle

    return types.SimpleNamespace(CreateFileW=Fn()), calls


def test_log_sink_windows_open_raises_with_the_last_error_when_createfile_fails(
    tmp_path, monkeypatch
):
    k32, _ = _fake_kernel32(ctypes.c_void_p(-1).value)
    monkeypatch.setattr(ctypes, "WinDLL", lambda *a, **k: k32, raising=False)
    monkeypatch.setattr(ctypes, "get_last_error", lambda: 32, raising=False)
    monkeypatch.setattr(log_file_sink, "msvcrt", types.SimpleNamespace(), raising=False)
    sink = LogFileSink(tmp_path, "svc", max_bytes=1000)
    with pytest.raises(OSError) as caught:
        sink._open_windows()
    assert caught.value.errno == 32
    assert "CreateFileW failed" in str(caught.value)


def test_log_sink_windows_open_hands_the_handle_to_msvcrt_in_append_mode(tmp_path, monkeypatch):
    k32, calls = _fake_kernel32(77)
    opened = []
    monkeypatch.setattr(ctypes, "WinDLL", lambda *a, **k: k32, raising=False)
    monkeypatch.setattr(
        log_file_sink,
        "msvcrt",
        types.SimpleNamespace(open_osfhandle=lambda h, flags: opened.append((h, flags)) or 5),
        raising=False,
    )
    sink = LogFileSink(tmp_path, "svc", max_bytes=1000)
    assert sink._open_windows() == 5
    assert calls[0][0] == str(sink.path)
    assert calls[0][1] == log_file_sink.WIN_APPEND_ACCESS
    handle, flags = opened[0]
    assert handle == 77
    assert flags & os.O_APPEND and flags & os.O_WRONLY


class _Chunks:
    """A stdin pipe whose `read` yields the queued items, raising an item that is an exception."""

    def __init__(self, items):
        self.items = list(items)

    def read(self, size):
        item = self.items.pop(0)
        if isinstance(item, BaseException):
            raise item
        return item


class _Loop:
    def __init__(self):
        self.calls = []

    def call_soon_threadsafe(self, fn, *args):
        self.calls.append((fn.__name__, args))


def test_stdin_pump_without_read1_uses_read_and_stops_at_a_closed_pipe():
    loop = _Loop()
    reader = asyncio.StreamReader.__new__(asyncio.StreamReader)
    mcp_server._pump_stdin_to_reader(_Chunks([b"ab", ValueError("closed")]), loop, reader)
    assert loop.calls == [("feed_data", (b"ab",)), ("feed_eof", ())]


def test_stdin_pump_stops_on_an_os_error_and_still_signals_eof():
    loop = _Loop()
    reader = asyncio.StreamReader.__new__(asyncio.StreamReader)
    mcp_server._pump_stdin_to_reader(_Chunks([OSError("broken")]), loop, reader)
    assert loop.calls == [("feed_eof", ())]
