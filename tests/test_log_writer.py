"""Tests for the bounded-queue log writer."""

from unittest.mock import MagicMock

from dreamference.config.log_field import LogField
from dreamference.config.log_level_spec import LogLevelSpec
from dreamference.config.log_redactor import LogRedactor
from dreamference.config.log_writer import QUEUE_SIZE, RETRY_AFTER_S, LogWriter


def make(spec: str = "", default: str = "info") -> tuple[LogWriter, MagicMock]:
    writer = LogWriter(clock=lambda: 100.0)
    sink = MagicMock()
    writer.configure("node-a", LogLevelSpec.parse(spec), sink, LogRedactor(), default)
    return writer, sink


def test_unconfigured_writer_drops_everything() -> None:
    writer = LogWriter()
    writer.error("boom")
    assert writer.queue.qsize() == 0
    assert not writer.enabled(0)


def test_configure_levels() -> None:
    assert make("debug")[0].limit == 3
    assert make("off")[0].limit == -1
    assert make("", "trace")[0].limit == 4
    assert make("node-a=warn")[0].limit == 1


def test_enabled_follows_limit() -> None:
    writer, _ = make("warn")
    assert writer.enabled(0)
    assert writer.enabled(1)
    assert not writer.enabled(2)


def test_level_filter_skips_queue() -> None:
    writer, _ = make("warn")
    writer.info("quiet")
    assert writer.queue.qsize() == 0
    writer.error("loud", LogField.count(n=1))
    assert writer.queue.qsize() == 1
    writer.queue.get_nowait()
    writer.queue.task_done()


def test_flush_without_thread_processes_queue() -> None:
    writer, sink = make()
    writer.queue.put((100.0, 2, "hello", LogField.count(n=2)))
    writer.flush()
    sink.write.assert_called_once()
    assert "hello" in sink.write.call_args.args[0]
    assert writer.queue.qsize() == 0


def test_thread_writes_and_finish_is_safe() -> None:
    writer, sink = make()
    writer.info("threaded", LogField.count(n=1))
    writer.flush()
    assert writer.thread is not None
    assert sink.write.called
    writer.finish()
    writer.queue.put(None)


def test_pending_drops_are_reported_before_next_line() -> None:
    writer, sink = make()
    writer.queue_drops = 3
    writer.process((100.0, 2, "third", ()))
    lines = [c.args[0] for c in sink.write.call_args_list]
    assert "log lines dropped" in lines[0]
    assert "third" in lines[1]
    assert writer.queue_drops == 0
    assert QUEUE_SIZE == 8192


def test_sink_failure_sets_retry_and_counts() -> None:
    writer, sink = make()
    sink.write.side_effect = OSError("closed")
    writer.process((100.0, 2, "lost", ()))
    assert writer.io_drops == 1
    assert writer.retry_at == 100.0 + RETRY_AFTER_S
    sink.write.reset_mock()
    writer.process((100.5, 2, "skipped", ()))
    assert writer.io_drops == 2
    sink.write.assert_not_called()


def test_reconfigure_closes_old_sink_only() -> None:
    writer, old = make()
    writer.configure("node-a", LogLevelSpec.parse(""), old, LogRedactor())
    old.close.assert_not_called()
    new = MagicMock()
    writer.configure("node-a", LogLevelSpec.parse(""), new, LogRedactor())
    old.close.assert_called_once()
    assert writer.sink is new


def test_internal_failure_counts_io_drop() -> None:
    writer, _ = make()
    writer._start = MagicMock(side_effect=RuntimeError("no thread"))
    writer.info("x")
    assert writer.io_drops == 1
