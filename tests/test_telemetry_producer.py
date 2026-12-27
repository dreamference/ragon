"""The Python producer of the telemetry writer and the span of a `ragon-admin` command."""

import contextlib
import json
import os
import queue
import re
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Final

import pytest

from dreamference.cli import dreamference_cli_controller as cli
from dreamference.config import telemetry_producer as telemetry
from dreamference.config.setup_logging import command_span, telemetry_dir
from dreamference.config.telemetry_producer import TelemetryProducer
from dreamference.vllm_server.model_gate import TELEMETRY_SOURCES
from tests import test_logging_writer
from tests import test_telemetry_vectors as vectors

VECTORS: Final = Path(__file__).resolve().parents[1] / "ragon-rs" / "vectors" / "logging"
TRACE, SPAN = "01" * 16, "02" * 8

pytestmark = pytest.mark.skipif(not hasattr(socket, "AF_UNIX"), reason="the writer's Unix socket")


class StandInWriter:
    """Takes one component's frames as the Rust writer does; `raw` is every byte that came."""

    def __init__(self, directory: Path, component: str) -> None:
        directory.mkdir(parents=True, exist_ok=True)
        self.raw = b""
        self.clients: list[socket.socket] = []
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(directory / f"{component}.sock"))
        self.server.listen()
        self.server.settimeout(10)
        threading.Thread(target=self._accept, daemon=True).start()

    def _accept(self) -> None:
        while True:
            try:
                wire, _ = self.server.accept()
            except OSError:
                return
            self.clients.append(wire)
            wire.settimeout(10)
            threading.Thread(target=self._read, args=(wire,), daemon=True).start()

    def _read(self, wire: socket.socket) -> None:
        with wire, contextlib.suppress(OSError):
            while data := wire.recv(65536):
                self.raw += data

    def close(self) -> None:
        """End the reader side of each accepted connection."""
        for wire in self.clients:
            with contextlib.suppress(OSError):
                wire.shutdown(socket.SHUT_RDWR)
        self.server.close()

    def frames(self) -> list[dict]:
        return [payload for _, payload in self.sized_frames()]

    def sized_frames(self) -> list[tuple[int, dict]]:
        out, rest = [], self.raw
        while len(rest) >= 4 and len(rest) >= 4 + (size := int.from_bytes(rest[:4], "big")):
            out.append((4 + size, json.loads(rest[4 : 4 + size])))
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


def _span(payload: dict) -> dict:
    assert "resourceSpans" in payload, "a span frame must carry OTLP TracesData"
    (resource,) = payload["resourceSpans"]
    (scope,) = resource["scopeSpans"]
    (span,) = scope["spans"]
    return span


def _gate_case() -> tuple[dict, dict]:
    """Project the all-field vector onto the gate's public span inputs."""
    case = next(
        case
        for case in vectors.otlp_vectors()["records"]
        if case["name"] == "a span with every field"
    )
    record, payload = case["record"], case["payload"]
    assert record["component"] == "gate" and record["parent_span_id"]
    span = _span(payload)
    span["attributes"] = [
        field
        for field in span["attributes"]
        if field["key"] in {"ragon.outcome", "ragon.error_kind"}
    ]
    record["ts"] = (1 << 63) - 1
    span["startTimeUnixNano"] = str(record["ts"])
    span["endTimeUnixNano"] = str(record["ts"] + record["duration_ns"])
    return record, payload


def test_the_isolated_gate_copy_sends_the_shared_otlp_span():
    record, payload = _gate_case()
    with tempfile.TemporaryDirectory(prefix="rtel-") as directory:
        root = Path(directory)
        for source in TELEMETRY_SOURCES:
            shutil.copyfile(source, root / source.name)
        writer = StandInWriter(root, "gate")
        try:
            subprocess.run(
                [
                    os.getenv("RAGON_GATE_TEST_PYTHON", sys.executable),
                    "-I",
                    "-S",
                    "-c",
                    """
import json
import sys
sys.path.insert(0, sys.argv[1])
from model_gate_trace import ModelGateTrace
r = json.loads(sys.argv[2])
p = ModelGateTrace.load(sys.argv[1])
trace = r["trace_id"]
assert p.span(r["operation"], ((trace, r["span_id"]), (trace, r["parent_span_id"])),
              (r["ts"], r["duration_ns"]), (r["outcome"], r["error_kind"]))
assert p.flush(5)
assert not any("site-packages" in path for path in sys.path)
""",
                    directory,
                    json.dumps(record),
                ],
                check=True,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert writer.wait(1) == [payload], "gate must send the parsed OTLP vector"
            [(size, _)] = writer.sized_frames()
            assert size <= 4096
            assert len(writer.raw) == size
        finally:
            writer.close()


def test_every_ending_has_the_status_of_the_shared_cases(tmp_path):
    prefix = "a span that ended "
    wanted = {
        case["name"].removeprefix(prefix): _span(case["payload"])["status"]
        for case in vectors.otlp_vectors()["records"]
        if case["name"].startswith(prefix)
    }
    wanted["ok"] = {"code": 1}
    assert set(wanted) == telemetry.OUTCOMES
    writer = StandInWriter(tmp_path, "gate")
    producer = TelemetryProducer("gate", tmp_path)
    try:
        assert all(emit(producer, outcome) for outcome in wanted)
        assert [_span(frame)["status"] for frame in writer.wait(len(wanted))] == [*wanted.values()]
    finally:
        writer.close()


def test_words_outside_the_schema_make_no_record(tmp_path):
    writer = StandInWriter(tmp_path, "gate")
    producer = TelemetryProducer("gate", tmp_path)
    ids, times = ((TRACE, SPAN), None), (7, 9)
    try:
        for case in vectors.content_vectors():
            sentinel = case["input"]
            assert TelemetryProducer.parse(sentinel) is None
            assert not producer.span(sentinel, ids, times, ("ok", None))
            assert not producer.span("gate.route", ids, times, (sentinel, None))
            assert not producer.span("gate.route", ids, times, ("error", sentinel))
        assert not producer.span("gate.route", ids, times, ("ok", "internal"))
        with pytest.raises(KeyError):
            TelemetryProducer("web", tmp_path)
        assert emit(producer) and producer.flush(5)
        assert len(writer.wait(1)) == 1
        assert _span(writer.frames()[0])["name"] == "gate.forward"
    finally:
        writer.close()


def _loss_report(payload: dict, count: int) -> str:
    wanted = next(
        case["payload"]
        for case in vectors.otlp_vectors()["dropped"]
        if case["cumulative"] and list(case["totals"]) == ["unavailable"]
    )
    assert "resourceMetrics" in payload, "first frame on the connection must be MetricsData"
    (resource,) = payload["resourceMetrics"]
    producer = next(
        attr["value"]["stringValue"]
        for attr in resource["resource"]["attributes"]
        if attr["key"] == "ragon.producer"
    )
    assert re.fullmatch("[0-9a-f]{16}", producer)
    expected_resource = wanted["resourceMetrics"][0]
    expected_resource["resource"]["attributes"][1]["value"]["stringValue"] = producer
    expected_resource["scopeMetrics"][0]["metrics"][0]["sum"]["dataPoints"][0]["asInt"] = str(count)
    assert payload == wanted
    return producer


def test_the_gate_repeats_cumulative_otlp_losses_first_on_reconnect(tmp_path, monkeypatch):
    monkeypatch.setattr(telemetry, "RETRY_S", 0.0)
    producer = TelemetryProducer("gate", tmp_path)
    before = time.monotonic()
    assert emit(producer) and emit(producer)
    assert time.monotonic() - before < 1
    assert producer.flush(5) and producer.dropped == {"unavailable": 2}

    path = tmp_path / "gate.sock"
    writers = []
    try:
        for _ in range(2):
            writer = StandInWriter(tmp_path, "gate")
            writers.append(writer)
            assert emit(producer) and producer.flush(5)
            assert len(writer.wait(2)) == 2
            assert emit(producer) and producer.flush(5)
            assert len(writer.wait(3)) == 3
            writer.close()
            path.unlink()
        first, second = (writer.frames()[0] for writer in writers)
        assert _loss_report(first, 2) == _loss_report(second, 2)
        for writer in writers:
            assert [_span(payload)["name"] for payload in writer.frames()[1:]] == [
                "gate.forward",
                "gate.forward",
            ]
    finally:
        for writer in writers:
            writer.close()


def test_the_gate_reports_the_largest_otlp_number_for_a_larger_one(tmp_path):
    """The loss totals are the only OTLP integers of this producer: a span of it has no size."""
    writer = StandInWriter(tmp_path, "gate")
    producer = TelemetryProducer("gate", tmp_path)
    producer.dropped["unavailable"] = 1 << 64
    try:
        assert emit(producer) and producer.flush(5)
        _loss_report(writer.wait(2)[0], (1 << 63) - 1)
    finally:
        writer.close()


def test_a_restarted_writer_gets_the_next_record(tmp_path, monkeypatch):
    monkeypatch.setattr(telemetry, "RETRY_S", 0.0)
    first = StandInWriter(tmp_path, "gate")
    producer = TelemetryProducer("gate", tmp_path)
    emit(producer)
    first.wait(1)
    first.close()
    (tmp_path / "gate.sock").unlink()
    second = StandInWriter(tmp_path, "gate")
    try:
        emit(producer)
        assert _span(second.wait(1)[0])["name"] == "gate.forward"
    finally:
        second.close()


def test_a_full_queue_drops_and_counts_and_never_waits(tmp_path):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as deaf:
        deaf.bind(str(tmp_path / "gate.sock"))
        deaf.listen()
        producer = TelemetryProducer("gate", tmp_path)
        results: queue.Queue[int] = queue.Queue()

        def flood() -> None:
            refused = sum(
                not producer.span(
                    "gate.route",
                    ((TRACE, SPAN), (TRACE, "03" * 8)),
                    ((1 << 64) - 2, 1),
                    ("disconnected", "upstream_error"),
                )
                for _ in range(10_000)
            )
            results.put(refused)

        threading.Thread(target=flood, daemon=True).start()
        refused = results.get(timeout=5)
        assert refused > 0 and producer.dropped["queue_full"] == refused
        assert len(producer.queue) <= 256
        assert producer.queued <= 64 * 1024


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
    (payload,) = writer.wait(1)
    record = _span(payload)
    attrs = {item["key"]: item["value"]["stringValue"] for item in record["attributes"]}
    assert (record["name"], attrs["ragon.outcome"]) == ("admin.command", outcome)
    assert attrs.get("ragon.error_kind") == kind and "parentSpanId" not in record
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
            [sys.executable, "-c", code],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=10,
        )
        logs.append(re.sub(r"(?m)^\S+ |pid=\d+", "", done.stderr))
    assert logs[0] == logs[1]
    assert len(logs[0].splitlines()) == 2 and "INFO done" in logs[0]


def test_the_text_logs_fixtures_pass_byte_for_byte_inside_a_span(home):
    writer = StandInWriter(telemetry_dir(), "admin")
    with command_span():
        test_logging_writer.test_the_shared_redaction_fixtures_pass_byte_for_byte()
    assert {"key": "ragon.outcome", "value": {"stringValue": "ok"}} in _span(writer.wait(1)[0])[
        "attributes"
    ]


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
        [sys.executable, "-c", code, str(tmp_path)],
        capture_output=True,
        text=True,
        env=env,
        timeout=10,
    )
    assert (done.returncode, done.stdout.strip()) == (0, "[]"), done.stderr
    assert not (tmp_path / "s" / "dreamference" / "logs" / "telemetry").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="the Linux node-monitor prototype")
def test_all_three_senders_store_one_span_each_in_the_prototype():
    """Run on a build host with checkout-built binaries and the desktop test dependencies."""
    monitor = os.getenv("RAGON_TELEMETRY_STORE_TEST_BIN")
    rust_sender = os.getenv("RAGON_TELEMETRY_RUST_TEST_BIN")
    if not monitor or not rust_sender:
        pytest.skip("set RAGON_TELEMETRY_STORE_TEST_BIN and RAGON_TELEMETRY_RUST_TEST_BIN")

    root = Path(__file__).resolve().parents[1]
    expected = [
        ("ragon.web", "web.turn", "11" * 16, "11" * 8),
        ("ragon.app", "desktop.ipc", "22" * 16, "22" * 8),
        ("ragon.gate", "gate.forward", TRACE, SPAN),
    ]
    with tempfile.TemporaryDirectory(prefix="rtel-") as directory:
        store = Path(directory) / "store"
        env = {**os.environ, "RAGON_TELEMETRY_SEND_TEST_DIR": str(store)}
        output = _run_prototype(monitor, rust_sender, root, env, store)
        files = sorted((store / "otlp").glob("traces-*.jsonl"))
        assert files, "the receiver stored no trace segments"
        on_disk = [line for file in files for line in file.read_bytes().splitlines()]
        for lines in (output.splitlines(), on_disk):
            records = [
                (scope["scope"]["name"], span["name"], span["traceId"], span["spanId"])
                for line in lines
                for resource in json.loads(line)["resourceSpans"]
                for scope in resource["scopeSpans"]
                for span in scope["spans"]
            ]
            assert sorted(records) == sorted(expected), "each sender's span must occur exactly once"


def _run_prototype(
    monitor: str, rust_sender: str, root: Path, env: dict[str, str], store: Path
) -> bytes:
    with tempfile.TemporaryFile() as child_err:
        child = subprocess.Popen(
            [monitor, "telemetry-store", "--dir", str(store)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=child_err,
        )
        assert child.stdin is not None and child.stdout is not None
        try:
            output = _send_to_prototype(child, rust_sender, root, env, store)
        except AssertionError as error:
            child_err.seek(0)
            error.add_note(child_err.read(2048).decode(errors="replace"))
            raise
        finally:
            if child.poll() is None:
                child.kill()
            child.stdin.close()
            child.stdout.close()
            child.wait(timeout=5)
        child_err.seek(0)
        assert child.returncode == 0, child_err.read(2048).decode(errors="replace")
        return output


def _send_to_prototype(
    child: subprocess.Popen, rust_sender: str, root: Path, env: dict[str, str], store: Path
) -> bytes:
    assert child.stdout is not None
    ready = bytearray()
    end = time.monotonic() + 10
    while len(ready) < len(b"ready\n"):
        assert select.select([child.stdout], [], [], max(0, end - time.monotonic()))[0], (
            "store did not announce readiness"
        )
        byte = os.read(child.stdout.fileno(), 1)
        if not byte:
            break
        ready.extend(byte)
    assert ready == b"ready\n", "the prototype did not write ready before exiting"

    subprocess.run(
        [rust_sender, "--exact", "send_one_span_to_the_prototype", "--ignored"],
        check=True,
        env=env,
        timeout=15,
    )
    subprocess.run(
        ["npm", "test", "--", "src/telemetry.test.ts", "-t", "sends one span to the prototype"],
        cwd=root / "desktop" / "electron",
        check=True,
        env=env,
        timeout=20,
    )
    gate = TelemetryProducer("gate", store)
    assert emit(gate) and gate.flush(5)
    assert not gate.dropped
    # communicate closes the leash and waits for clean drain, so duplicate final batches count too.
    output, _ = child.communicate(timeout=10)
    return output
