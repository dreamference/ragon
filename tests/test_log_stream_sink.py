"""Tests for dreamference.config.log_stream_sink.LogStreamSink."""

import io

import pytest

from dreamference.config.log_stream_sink import PRIORITY, LogStreamSink


class RaisingStream:
    """A TextIO stand-in whose write or flush raises OSError."""

    def __init__(self, fail_on: str) -> None:
        self.fail_on = fail_on

    def write(self, _chunk: str) -> int:
        if self.fail_on == "write":
            raise OSError("boom")
        return 1

    def flush(self) -> None:
        if self.fail_on == "flush":
            raise OSError("boom")


def line(level: str) -> str:
    return f"2026-12-18T00:00:00Z app {level} a message"


def test_write_plain_line_flushes_once():
    stream = io.StringIO()
    LogStreamSink(stream=stream).write(line("INFO"))
    assert stream.getvalue() == line("INFO") + "\n"


def test_write_uses_stderr_when_no_stream(monkeypatch):
    stream = io.StringIO()
    monkeypatch.setattr("sys.stderr", stream)
    LogStreamSink().write(line("INFO"))
    assert stream.getvalue() == line("INFO") + "\n"


def test_journald_prefixes_each_level():
    expected = {
        "ERROR": PRIORITY[0],
        "WARN": PRIORITY[1],
        "INFO": PRIORITY[2],
        "DEBUG": PRIORITY[3],
        "TRACE": PRIORITY[4],
    }
    for level, priority in expected.items():
        stream = io.StringIO()
        LogStreamSink(stream=stream, journald=True).write(line(level))
        assert stream.getvalue() == f"{priority}{line(level)}\n"


def test_journald_falls_back_to_info_priority():
    for bad in ("not a log line", "2026-12-18T00:00:00", "2026-12-18T00:00:00 FATAL app: x"):
        stream = io.StringIO()
        LogStreamSink(stream=stream, journald=True).write(bad)
        assert stream.getvalue() == PRIORITY[2] + bad + "\n"


@pytest.mark.parametrize("fail_on", ["write", "flush"])
def test_stream_error_propagates(fail_on):
    with pytest.raises(OSError, match="boom"):
        LogStreamSink(stream=RaisingStream(fail_on)).write(line("INFO"))


def test_close_is_a_noop():
    LogStreamSink(stream=io.StringIO()).close()
