"""Unit tests for dreamference.config.setup_logging."""

import errno
import os
from importlib import metadata
from pathlib import Path
from types import SimpleNamespace

import pytest

import dreamference.config.dreamference_config as config_mod
import dreamference.config.setup_logging as mod
from dreamference.cli import main
from dreamference.config.log_file_sink import LogFileSink
from dreamference.config.log_stream_sink import LogStreamSink
from dreamference.config.setup_logging import ragon_log, setup_logging

pytestmark = pytest.mark.usefixtures("fresh_log_writer")


class RecordingSink:
    def __init__(self) -> None:
        self.lines: list[str] = []
        self.closed = 0

    def write(self, line: str) -> None:
        self.lines.append(line)

    def close(self) -> None:
        self.closed += 1


def test_state_logs_dir_and_log_salt(tmp_path, monkeypatch):
    xdg = tmp_path / "xdg"
    assert mod.state_logs_dir({"XDG_STATE_HOME": str(xdg)}) == xdg / "dreamference" / "logs"
    default_dir = Path.home() / ".local" / "state" / "dreamference" / "logs"
    assert mod.state_logs_dir({"XDG_STATE_HOME": ""}) == default_dir
    monkeypatch.setenv("XDG_STATE_HOME", str(xdg))
    assert mod.state_logs_dir() == xdg / "dreamference" / "logs"

    logs_dir = tmp_path / "state" / "logs"
    first = mod.log_salt(logs_dir)
    salt_file = logs_dir.parent / "log-salt"
    assert len(first) == 32 and mod.log_salt(logs_dir) == first
    if os.name != "nt":
        assert (salt_file.stat().st_mode & 0o777) == 0o600
    salt_file.write_text("not-valid-hex", encoding="utf-8")
    assert len(mod.log_salt(logs_dir)) == 32
    blocked = tmp_path / "blocked" / "logs"
    (blocked.parent / "log-salt").mkdir(parents=True)
    assert len(mod.log_salt(blocked)) == 32


def test_choose_sink_selects_journald_stderr_docker_or_file(tmp_path, monkeypatch):
    monkeypatch.setattr(Path, "exists", lambda _self: False)
    stream = os.fstat(2)
    j_env = {"JOURNAL_STREAM": f"{stream.st_dev}:{stream.st_ino}", "RAGON_LOG_SINK": "stderr"}
    journal = mod.choose_sink("admin", tmp_path, j_env)
    assert isinstance(journal, LogStreamSink) and journal.journald is True
    stderr = mod.choose_sink("admin", tmp_path, {"RAGON_LOG_SINK": "stderr"})
    assert isinstance(stderr, LogStreamSink) and stderr.journald is False
    file_sink = mod.choose_sink("admin", tmp_path, {})
    assert isinstance(file_sink, LogFileSink) and file_sink.path == tmp_path / "admin.log"
    monkeypatch.setattr(Path, "exists", lambda self: self == Path("/.dockerenv"))
    docker = mod.choose_sink("admin", tmp_path, {})
    assert isinstance(docker, LogStreamSink) and docker.journald is False


@pytest.mark.parametrize("journal", ["8:17978", "8", ""])
def test_a_command_with_the_journal_variable_of_another_process_logs_to_its_file(
    journal, log_in_file, tmp_path, monkeypatch, capsys
):
    """A service's children inherit `JOURNAL_STREAM`; their own standard error may be no journal (#5179)."""
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path))
    monkeypatch.setenv("JOURNAL_STREAM", journal)
    with pytest.raises(SystemExit) as stop:
        main(["--help"])
    ragon_log.flush()
    assert stop.value.code == 0
    log = tmp_path / "dreamference/logs/admin.log"
    assert " admin INFO start version=" in log.read_text(encoding="utf-8")
    assert "INFO start" not in capsys.readouterr().err


def test_without_a_standard_error_there_is_no_journal(monkeypatch):
    fstat = os.fstat

    def closed(descriptor):
        if descriptor == 2:
            raise OSError(errno.EBADF, "Bad file descriptor")
        return fstat(descriptor)

    monkeypatch.setattr(mod.os, "fstat", closed)
    assert mod.under_journald({"JOURNAL_STREAM": "8:17978"}) is False


def test_setup_logging_level_selection_and_start_line(tmp_path, monkeypatch):
    env = {"XDG_STATE_HOME": str(tmp_path), "RAGON_LOG": "  error,admin=debug  "}
    sink = RecordingSink()
    assert setup_logging("admin", spec="warn", sink=sink, environ=env) is ragon_log
    ragon_log.flush()
    assert (ragon_log.limit, sink.lines) == (1, [])

    def _no_pkg(_pkg: str) -> str:
        raise metadata.PackageNotFoundError

    monkeypatch.setattr(metadata, "version", _no_pkg)
    setup_logging("admin", spec=None, sink=sink, environ=env)
    ragon_log.flush()
    assert (ragon_log.limit, len(sink.lines)) == (3, 1)
    assert " admin INFO start version=unknown " in sink.lines[0]
    assert "log_format=1" in sink.lines[0]

    monkeypatch.setattr(
        config_mod, "DreamferenceConfig", lambda: SimpleNamespace(log_level="trace")
    )
    blank = {"XDG_STATE_HOME": str(tmp_path), "RAGON_LOG": "  "}
    setup_logging("web", spec=None, sink=sink, environ=blank)
    ragon_log.flush()
    assert (ragon_log.component, ragon_log.limit) == ("web", 4)


def test_setup_logging_idempotent_reconfiguration_and_never_raises(tmp_path, monkeypatch):
    env = {"XDG_STATE_HOME": str(tmp_path)}
    first, second = RecordingSink(), RecordingSink()
    assert setup_logging("admin", spec="info", sink=first, environ=env) is ragon_log
    assert setup_logging("admin", spec="debug", sink=first, environ=env) is ragon_log
    ragon_log.flush()
    assert (first.closed, len(first.lines)) == (0, 2)

    assert setup_logging("admin", spec="info", sink=second, environ=env) is ragon_log
    ragon_log.info("ping")
    ragon_log.flush()
    assert (first.closed, second.closed, len(first.lines), len(second.lines)) == (1, 0, 2, 2)

    def _fail(*_args: object) -> None:
        raise RuntimeError("boom")

    monkeypatch.setattr(mod, "choose_sink", _fail)
    assert setup_logging("admin", spec="info", sink=None, environ=env) is ragon_log
