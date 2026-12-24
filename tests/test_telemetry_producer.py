"""The Python producer of the telemetry writer and the span of a `ragon-admin` command."""

import contextlib
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import pytest

from dreamference.cli import dreamference_cli_controller as cli
from dreamference.config import telemetry_producer as telemetry
from dreamference.config.setup_logging import command_span, telemetry_dir
from dreamference.config.telemetry_producer import TelemetryProducer
from tests import test_logging_writer

VECTORS = Path(__file__).resolve().parents[1] / "ragon-rs" / "vectors" / "logging"
TRACE, SPAN = "01" * 16, "02" * 8

pytestmark = pytest.mark.skipif(not hasattr(socket, "AF_UNIX"), reason="the writer's Unix socket")


class StandInWriter:
    """Takes one component's frames as the Rust writer does; `raw` is every byte that came."""

    def __init__(self, directory: Path, component: str) -> None:
        directory.mkdir(parents=True, exist_ok=True)
        self.raw = b""
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(directory / f"{component}.sock"))
        self.server.listen()
        threading.Thread(target=self._accept, daemon=True).start()

    def _accept(self) -> None:
        while True:
            try:
                wire, _ = self.server.accept()
            except OSError:
                return
            threading.Thread(target=self._read, args=(wire,), daemon=True).start()

    def _read(self, wire: socket.socket) -> None:
        while data := wire.recv(65536):
            self.raw += data

    def frames(self) -> list[dict]:
        out, rest = [], self.raw
        while len(rest) >= 4 and len(rest) >= 4 + (size := int.from_bytes(rest[:4], "big")):
            out.append(json.loads(rest[4 : 4 + size]))
            rest = rest[4 + size :]
        return out

    def wait(self, count: int) -> list[dict]:
        """The first `count` frames, once they are here."""
        end = time.monotonic() + 10
        while len(self.frames()) < count:
            assert time.monotonic() < end, f"{len(self.frames())} of {count} frames came"
            time.sleep(0.01)
        return self.frames()


def emit(producer: TelemetryProducer, outcome: str = "ok", kind: str | None = None) -> bool:
    operation = min(producer.operations)
    return producer.span(operation, ((TRACE, SPAN), None), (7, 9), (outcome, kind))


@pytest.fixture
def home(tmp_path, monkeypatch):
    """A home of its own, with telemetry on."""
    (tmp_path / "ragon").mkdir()
    (tmp_path / "ragon" / "config.toml").write_text("[features]\ntelemetry = true\n")
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "ragon"))
    # A socket's path has at most 107 bytes: a pytest worker's folder is too long for one.
    with tempfile.TemporaryDirectory(prefix="ragon-", dir="/tmp") as state:
        monkeypatch.setenv("XDG_STATE_HOME", state)
        yield tmp_path


def test_the_carrier_reads_every_vector():
    for case in json.loads((VECTORS / "telemetry-v1.json").read_text())["traceparent"]:
        expected = case["expected"]
        assert TelemetryProducer.parse(case["input"]) == (expected and tuple(expected[:2])), case


def test_a_new_context_is_a_carrier_the_next_service_reads():
    root = TelemetryProducer.context()
    child = TelemetryProducer.context(root)
    assert child[0] == root[0] and child[1] != root[1]
    assert TelemetryProducer.parse(TelemetryProducer.header(child)) == child
    assert TelemetryProducer.context()[0] != root[0]


def test_the_records_are_the_fixture_the_rust_writer_reads(tmp_path):
    """`ragon-rs/log/tests/telemetry_python.rs` reads the same file through the writer's own check."""
    spans = json.loads((VECTORS / "python-spans.json").read_text())
    for component in ("gate", "admin"):
        writer = StandInWriter(tmp_path / component, component)
        producer = TelemetryProducer(component, tmp_path / component)
        wanted = [span for span in spans if span["component"] == component]
        for span in wanted:
            parent = span.get("parent_span_id")
            assert producer.span(
                span["operation"],
                (
                    (span["trace_id"], span["span_id"]),
                    (span["trace_id"], parent) if parent else None,
                ),
                (span["ts"], span["duration_ns"]),
                (span["outcome"], span.get("error_kind")),
            )
        assert writer.wait(len(wanted)) == wanted


def test_words_outside_the_schema_make_no_record(tmp_path):
    producer = TelemetryProducer("gate", tmp_path)
    ids, times = ((TRACE, SPAN), None), (7, 9)
    assert not producer.span("admin.command", ids, times, ("ok", None))
    assert not producer.span("gate.route", ids, times, ("a prompt", None))
    assert not producer.span("gate.route", ids, times, ("error", "a prompt"))
    assert not producer.span("gate.route", ids, times, ("ok", "internal"))
    with pytest.raises(KeyError):
        TelemetryProducer("web", tmp_path)


def test_a_missing_writer_costs_nothing_and_its_drops_are_told_to_the_next(tmp_path, monkeypatch):
    monkeypatch.setattr(telemetry, "RETRY_S", 0.0)
    producer = TelemetryProducer("gate", tmp_path)
    before = time.monotonic()
    assert emit(producer) and emit(producer)
    assert producer.flush(5) and time.monotonic() - before < 2
    assert producer.dropped == {"unavailable": 2}
    writer = StandInWriter(tmp_path, "gate")
    assert emit(producer)
    report = writer.wait(2)[0]
    assert re.fullmatch("[0-9a-f]{16}", report.pop("producer"))
    assert report == {"dropped": {"unavailable": 2}}
    # A connection is told again only when more was lost.
    assert emit(producer) and len(writer.wait(3)) == 3
    assert "dropped" not in writer.frames()[2]


def test_drops_a_writer_never_read_are_told_to_the_next(tmp_path, monkeypatch):
    monkeypatch.setattr(telemetry, "RETRY_S", 0.0)
    producer = TelemetryProducer("gate", tmp_path)
    assert emit(producer) and producer.flush(5)
    path = tmp_path / "gate.sock"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as deaf:
        deaf.bind(str(path))
        deaf.listen()
        assert emit(producer) and producer.flush(5)
        # Both frames lie in the buffer of a connection that is never accepted.
        assert producer.wire is not None and producer.dropped == {"unavailable": 1}
    path.unlink()
    second = StandInWriter(tmp_path, "gate")
    assert emit(producer)
    told = second.wait(2)[0]
    assert told["dropped"] == {"unavailable": 1}
    # The next connection hears the total again under the same name, so it can be counted once.
    producer.wire.shutdown(socket.SHUT_RDWR)
    second.server.close()
    path.unlink()
    third = StandInWriter(tmp_path, "gate")
    assert emit(producer)
    assert third.wait(2)[0] == told


def test_a_connection_is_told_the_shared_drop_reports(tmp_path):
    """The Rust writer and producer and the desktop app read the same file."""
    reports = json.loads((VECTORS / "drop-reports.json").read_text(encoding="utf-8"))["totals"]
    assert reports
    for number, wanted in enumerate(reports):
        directory = tmp_path / str(number)
        writer = StandInWriter(directory, "gate")
        producer = TelemetryProducer("gate", directory)
        producer.producer = wanted["producer"]
        producer.dropped.update(wanted["dropped"])
        assert emit(producer)
        assert writer.wait(2)[0] == wanted


def test_a_restarted_writer_gets_the_next_record(tmp_path, monkeypatch):
    monkeypatch.setattr(telemetry, "RETRY_S", 0.0)
    first = StandInWriter(tmp_path, "gate")
    producer = TelemetryProducer("gate", tmp_path)
    emit(producer)
    first.wait(1)
    producer.wire.shutdown(socket.SHUT_RDWR)
    first.server.close()
    (tmp_path / "gate.sock").unlink()
    second = StandInWriter(tmp_path, "gate")
    emit(producer)
    assert second.wait(1)[0]["operation"] == "gate.forward"


def test_a_full_queue_drops_and_counts_and_never_waits(tmp_path, monkeypatch):
    gate = threading.Event()
    monkeypatch.setattr(TelemetryProducer, "_deliver", lambda self, frame: gate.wait(10))
    producer = TelemetryProducer("gate", tmp_path)
    kept = [emit(producer) for _ in range(telemetry.QUEUE_MAX_RECORDS + 50)]
    assert not kept[-1] and producer.dropped["queue_full"] == kept.count(False)
    assert len(producer.queue) <= telemetry.QUEUE_MAX_RECORDS
    assert producer.queued <= telemetry.QUEUE_MAX_BYTES
    gate.set()


@pytest.mark.parametrize(
    ("raised", "outcome", "kind"),
    [
        (None, "ok", None),
        (SystemExit(0), "ok", None),
        (SystemExit(3), "error", None),
        (KeyboardInterrupt(), "cancelled", None),
        (ValueError("O-A1 synthetic prompt"), "error", "internal"),
    ],
)
def test_an_admin_command_is_one_root_span_with_its_outcome(
    home, monkeypatch, raised, outcome, kind
):
    writer = StandInWriter(telemetry_dir(), "admin")

    def run(argv, log_startup=False):
        if raised is not None:
            raise raised

    monkeypatch.setattr(cli.DreamferenceCLIController, "run_cli", run)
    with contextlib.suppress(SystemExit, ValueError):
        cli.main(["O-A1", "synthetic", "file"])
    # The end of the command waited for the writer: the process may be gone by now.
    (record,) = writer.wait(1)
    assert (record["operation"], record["outcome"]) == ("admin.command", outcome)
    assert record.get("error_kind") == kind and "parent_span_id" not in record
    assert b"synthetic" not in writer.raw


def test_the_text_log_is_the_same_with_telemetry_on_and_off(home):
    """Each state in a process of its own, as a command is; only the time and process ID differ."""
    code = (
        "from dreamference.config import setup_logging as s\n"
        "s.setup_logging('admin', 'info')\n"
        "with s.command_span(): s.ragon_log.info('done')\n"
    )
    logs = []
    for state in ("true", "false"):
        (home / "ragon" / "config.toml").write_text(f"[features]\ntelemetry = {state}\n")
        env = {**os.environ, "RAGON_LOG_SINK": "stderr"}
        env.pop("JOURNAL_STREAM", None)
        done = subprocess.run(
            [sys.executable, "-c", code], env=env, check=True, capture_output=True, text=True
        )
        logs.append(re.sub(r"(?m)^\S+ |pid=\d+", "", done.stderr))
    assert logs[0] == logs[1]
    assert len(logs[0].splitlines()) == 2 and "INFO done" in logs[0]


def test_the_text_logs_fixtures_pass_byte_for_byte_inside_a_span(home):
    writer = StandInWriter(telemetry_dir(), "admin")
    with command_span():
        test_logging_writer.test_the_shared_redaction_fixtures_pass_byte_for_byte()
    assert writer.wait(1)[0]["outcome"] == "ok"


@pytest.mark.parametrize(
    "config",
    [
        None,
        "",
        "[features]\ntelemetry = false\n",
        "telemetry = [",
        "[features]\ntelemetry = 'true'\n",
    ],
)
def test_with_telemetry_off_no_producer_and_no_sdk_is_loaded(tmp_path, config):
    """In a process of its own: here other tests have loaded the modules."""
    if config is not None:
        (tmp_path / "config.toml").write_text(config)
    code = (
        "import sys\n"
        "from dreamference.config.setup_logging import command_span\n"
        "with command_span(): pass\n"
        "from dreamference.vllm_server.model_gate import ModelGate\n"
        "from dreamference.vllm_server.model_gate_service import ModelGateService\n"
        "gate = ModelGateService(('127.0.0.1', 0), ('127.0.0.1', 1), sys.argv[1])\n"
        "assert gate.telemetry is None and ModelGate.telemetry_mounts() == []\n"
        "words = ('opentelemetry', 'telemetry_producer', 'model_gate_trace')\n"
        "print([name for name in sys.modules if any(word in name for word in words)])\n"
    )
    env = {**os.environ, "CODEX_HOME": str(tmp_path), "XDG_STATE_HOME": str(tmp_path / "s")}
    env.pop("RAGON_TELEMETRY_DIR", None)
    done = subprocess.run(
        [sys.executable, "-c", code, str(tmp_path)], capture_output=True, text=True, env=env
    )
    assert (done.returncode, done.stdout.strip()) == (0, "[]"), done.stderr
    assert not (tmp_path / "s" / "dreamference" / "logs" / "telemetry").exists()
