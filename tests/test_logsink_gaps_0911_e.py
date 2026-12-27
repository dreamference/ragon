"""0.9.11 gaps: the log sink's Windows open and rotate paths."""

import os
from types import SimpleNamespace

import pytest

from dreamference.config import log_file_sink as sink_mod
from dreamference.config.log_file_sink import LogFileSink


@pytest.fixture
def as_windows(monkeypatch):
    """Takes the sink's Windows branches while the open itself stays a POSIX open."""
    monkeypatch.setattr(sink_mod, "WINDOWS_OS_NAME", os.name)
    calls = []

    def fake_open(self):
        calls.append("open_windows")
        return os.open(self.path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)

    monkeypatch.setattr(LogFileSink, "_open_windows", fake_open)
    return calls


def test_open_goes_through_the_windows_opener_on_nt(tmp_path, as_windows):
    sink = LogFileSink(tmp_path / "logs", "comp")
    sink.write("hello")
    sink.close()
    assert as_windows == ["open_windows"]
    assert (tmp_path / "logs" / "comp.log").read_text() == "hello\n"


def test_rotate_closes_the_file_before_renaming_on_nt(tmp_path, as_windows, monkeypatch):
    sink = LogFileSink(tmp_path, "comp", max_bytes=20)
    order = []
    real_close, real_shift = sink.close, sink._shift
    monkeypatch.setattr(sink, "close", lambda: (order.append("close"), real_close())[1])
    monkeypatch.setattr(sink, "_shift", lambda: (order.append("shift"), real_shift())[1])
    sink.write("x" * 30)
    sink.close()
    assert order.index("close") < order.index("shift")
    assert (tmp_path / "comp.1.log").read_text() == "x" * 30 + "\n"


def _fake_windows(monkeypatch, handle, fd=7):
    k32 = SimpleNamespace(handle=handle, args=None)

    def create(*args):
        k32.args = args
        return handle

    k32.CreateFileW = create
    opened = []
    monkeypatch.setattr(
        sink_mod.ctypes, "WinDLL", lambda name, use_last_error=False: k32, raising=False
    )
    monkeypatch.setattr(sink_mod.ctypes, "get_last_error", lambda: 32, raising=False)
    fake_msvcrt = SimpleNamespace(
        open_osfhandle=lambda h, flags: (opened.append((h, flags)), fd)[1]
    )
    monkeypatch.setattr(sink_mod, "msvcrt", fake_msvcrt)
    return k32, opened


def test_open_windows_passes_append_share_all_and_open_always(tmp_path, monkeypatch):
    k32, opened = _fake_windows(monkeypatch, handle=1234, fd=9)
    sink = LogFileSink(tmp_path, "comp")
    assert sink._open_windows() == 9
    path, access, share, _sec, disposition, attrs, _tmpl = k32.args
    assert path == str(tmp_path / "comp.log")
    assert (access, share, disposition, attrs) == (0x00100004, 0x07, 4, 0x80)
    handle, flags = opened[0]
    assert handle == 1234 and flags & os.O_APPEND and flags & os.O_WRONLY


@pytest.mark.parametrize(
    "handle", [0, None, 2 ** (8 * __import__("ctypes").sizeof(__import__("ctypes").c_void_p)) - 1]
)
def test_open_windows_raises_oserror_with_the_last_error(tmp_path, monkeypatch, handle):
    _k32, opened = _fake_windows(monkeypatch, handle=handle)
    sink = LogFileSink(tmp_path, "comp")
    with pytest.raises(OSError, match="CreateFileW failed") as caught:
        sink._open_windows()
    assert caught.value.errno == 32
    assert opened == []
