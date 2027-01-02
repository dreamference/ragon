"""The model gate's spans: whose trace a request continues, how it ended, and what never gets in."""

import asyncio
import json
import os
import shutil
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.node.group_endpoint.forward_result import ForwardResult
from dreamference.vllm_server import model_gate, model_gate_compat, model_gate_trace
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_service import RUN_FILE, ModelGateService
from dreamference.vllm_server.model_gate_trace import ModelGateTrace
from tests.test_telemetry_producer import VECTORS, StandInWriter

TRACE, CALLER = "0a" * 16, "0b" * 8
CARRIER = f"00-{TRACE}-{CALLER}-01"
SENTINELS = [
    case["input"] for case in json.loads((VECTORS / "telemetry-v1.json").read_text())["content"]
]
# The keys of an OTLP span by the names of the schema.
SPAN_NAMES = {
    "traceId": "trace_id",
    "spanId": "span_id",
    "parentSpanId": "parent_span_id",
    "name": "operation",
}

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="the gate's container runs on Linux"
)


class SpanWriter(StandInWriter):
    """The writer, with each OTLP span by the names of the schema."""

    def frames(self) -> list[dict]:
        return [self.fields(payload) for payload in super().frames()]

    @classmethod
    def fields(cls, payload: dict) -> dict:
        """A key without a name of the schema stays as it came, so that a test sees it."""
        (resource,) = payload.pop("resourceSpans")
        (scope,) = resource.pop("scopeSpans")
        (span,) = scope.pop("spans")
        assert not payload and resource == {
            "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "ragon"}}]}
        }
        assert scope == {"scope": {"name": "ragon.gate", "version": "1"}}
        start, end = int(span.pop("startTimeUnixNano")), int(span.pop("endTimeUnixNano"))
        out = {"ts": start, "duration_ns": end - start}
        for item in span.pop("attributes"):
            out[item["key"].removeprefix("ragon.")] = item["value"]["stringValue"]
        code = {"ok": {"code": 1}, "cancelled": {}}.get(out["outcome"], {"code": 2})
        assert (span.pop("kind"), span.pop("status")) == (1, code)
        return out | {SPAN_NAMES.get(key, key): value for key, value in span.items()}


class Engine:
    """A stand-in engine: keeps each request's bytes and answers with `answer`, then closes."""

    def __init__(self) -> None:
        self.answer = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: one\n\n"
        self.hold = threading.Event()
        self.hold.set()
        self.seen: list[bytes] = []
        self.server = socket.create_server(("127.0.0.1", 0))
        self.port = self.server.getsockname()[1]
        threading.Thread(target=self._serve, daemon=True).start()

    def _serve(self) -> None:
        while True:
            try:
                client, _ = self.server.accept()
            except OSError:
                return
            threading.Thread(target=self._answer, args=(client,), daemon=True).start()

    def _answer(self, client: socket.socket) -> None:
        with client:
            data = b""
            while b"\r\n\r\n" not in data or (data[:4] == b"POST" and data[-1:] != b"}"):
                if not (more := client.recv(65536)):
                    return
                data += more
            if data[:4] != b"POST":  # the gate's own question about the engine
                client.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                return
            self.seen.append(data)
            client.sendall(self.answer)
            self.hold.wait(10)

    def carriers(self) -> list[str]:
        """The trace headers of the last request."""
        head = self.seen[-1].split(b"\r\n\r\n")[0].decode().lower().split("\r\n")
        return [line for line in head if line.startswith(("traceparent", "tracestate", "baggage"))]


class Gate:
    """A gate on a loop of its own, in front of an engine."""

    def __init__(self, state: Path, engine_port: int) -> None:
        self.loop = asyncio.new_event_loop()
        self.service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", engine_port), str(state))
        self.port = self.loop.run_until_complete(self.service.start())
        self.thread = threading.Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()

    def stop(self) -> None:
        self.loop.call_soon_threadsafe(self.service.server.close)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(10)

        async def finish() -> None:
            pending = asyncio.all_tasks() - {asyncio.current_task()}
            for task in pending:
                task.cancel()
            await asyncio.gather(*pending, return_exceptions=True)

        self.loop.run_until_complete(finish())
        self.loop.close()

    def ask(self, *headers: str, text: str = "hi", path: str = "/v1/chat/completions") -> bytes:
        """Send one request and read the whole answer."""
        with self.send(*headers, text=text, path=path) as client:
            answer = b""
            while data := client.recv(65536):
                answer += data
        return answer

    def send(
        self, *headers: str, text: str = "hi", path: str = "/v1/chat/completions"
    ) -> socket.socket:
        body = json.dumps({"model": "m", "messages": [{"role": "user", "content": text}]})
        lines = [f"POST {path} HTTP/1.1", "Host: gate", f"Content-Length: {len(body)}", *headers]
        client = socket.create_connection(("127.0.0.1", self.port), timeout=10)
        client.sendall("\r\n".join([*lines, "", body]).encode())
        return client


@pytest.fixture
def engine():
    made = Engine()
    yield made
    made.hold.set()
    made.server.close()


@pytest.fixture
def traced(tmp_path, engine, monkeypatch):
    """A gate with telemetry on, the writer it reports to and the engine behind it."""
    monkeypatch.setenv("RAGON_TELEMETRY_DIR", str(tmp_path / "t"))
    writer = SpanWriter(tmp_path / "t", "gate")
    (tmp_path / "gate").mkdir()
    gate = Gate(tmp_path / "gate", engine.port)
    yield gate, writer
    gate.stop()


def by_operation(records: list[dict]) -> dict[str, dict]:
    return {record["operation"]: record for record in records}


def test_a_local_callers_trace_is_continued_and_the_engine_is_told_the_forward_span(traced, engine):
    gate, writer = traced
    gate.ask(f"TraceParent: {CARRIER}", "tracestate: a=b", "baggage: c=d")
    records = writer.wait(3)
    spans = by_operation(records)
    assert [r["operation"] for r in records] == ["gate.route", "gate.forward", "gate.request"]
    assert {r["trace_id"] for r in records} == {TRACE}
    assert {r["outcome"] for r in records} == {"ok"}
    request = spans["gate.request"]
    assert request["parent_span_id"] == CALLER
    for step in ("gate.route", "gate.forward"):
        assert spans[step]["parent_span_id"] == request["span_id"]
        assert request["ts"] <= spans[step]["ts"]
        assert spans[step]["duration_ns"] <= request["duration_ns"]
    forward = spans["gate.forward"]["span_id"]
    assert engine.carriers() == [f"traceparent: 00-{TRACE}-{forward}-01"]


@pytest.mark.parametrize(
    "headers",
    [
        (),
        (f"traceparent: {CARRIER.upper()}",),
        (f"traceparent: {CARRIER}-00",),
        (f"traceparent: 00-{'0' * 32}-{CALLER}-01",),
        (f"traceparent: {CARRIER}", f"traceparent: {CARRIER}"),
    ],
)
def test_an_invalid_or_missing_trace_starts_a_new_one(traced, engine, headers):
    gate, writer = traced
    gate.ask(*headers)
    records = writer.wait(3)
    request = by_operation(records)["gate.request"]
    assert "parent_span_id" not in request
    (trace,) = {r["trace_id"] for r in records}
    assert trace not in (TRACE, "0" * 32)
    assert len(engine.carriers()) == 1 and trace in engine.carriers()[0]


def test_a_caller_that_is_not_the_gates_own_account_starts_a_new_trace(traced, monkeypatch):
    gate, writer = traced
    monkeypatch.setattr(model_gate_trace.os, "getuid", lambda: os.geteuid() + 1)
    gate.ask(f"traceparent: {CARRIER}")
    records = writer.wait(3)
    assert "parent_span_id" not in by_operation(records)["gate.request"]
    assert TRACE not in {r["trace_id"] for r in records}


def test_only_a_socket_of_this_account_on_this_machine_is_trusted():
    with socket.create_server(("127.0.0.1", 0)) as server:
        own = server.getsockname()
        with socket.create_connection(own) as client:
            peer = client.getsockname()
            assert ModelGateTrace.same_account(peer, own)
            assert not ModelGateTrace.same_account(("192.0.2.7", peer[1]), own)
            assert not ModelGateTrace.same_account(peer, ("127.0.0.1", 1))
    for unknown in (None, ("", 1), ("not an address", 1)):
        assert not ModelGateTrace.same_account(unknown, own)


def test_a_refused_request_ends_its_route_as_refused(traced, tmp_path):
    gate, writer = traced
    now = time.time()
    record = {"holder": "n1", "started_at": now, "heartbeat": now, "allow": ["192.0.2.0/24"]}
    record |= {"networks": ["192.0.2.0/24"], "label": "a run"}
    (tmp_path / "gate" / RUN_FILE).write_text(json.dumps(record))
    assert not gate.ask().startswith(b"HTTP/1.1 200")
    records = writer.wait(2)
    assert [(r["operation"], r["outcome"]) for r in records] == [
        ("gate.route", "refused"),
        ("gate.request", "refused"),
    ]


def test_an_engine_that_is_down_and_one_that_fails_are_told_apart(traced, engine):
    gate, writer = traced
    answers = {b"500 Oops": "upstream_error", b"400 Bad": "invalid_request"}
    answers |= {b"401 No": "not_authorized", b"429 Slow": "resource_exhausted"}
    for status in answers:
        engine.answer = b"HTTP/1.1 " + status + b"\r\nContent-Length: 0\r\n\r\n"
        gate.ask()
    engine.answer = b""  # it closes without an answer
    gate.ask()
    engine.server.close()
    gate.ask()
    records = writer.wait(18)
    forwards = [r for r in records if r["operation"] == "gate.forward"]
    assert [(r["outcome"], r["error_kind"]) for r in forwards] == [
        *[("error", kind) for kind in answers.values()],
        ("error", "upstream_error"),
        ("error", "unavailable"),
    ]
    requests = [r["error_kind"] for r in records if r["operation"] == "gate.request"]
    assert requests == [r["error_kind"] for r in forwards]


@pytest.mark.parametrize(
    ("outcome", "status", "ending"),
    [
        ("finished", 200, ("ok", None)),
        ("finished", 400, ("error", "invalid_request")),
        ("cut", 200, ("error", "upstream_error")),
        ("failed", 503, ("error", "unavailable")),
        ("no-link", 503, ("error", "unavailable")),
        ("refused", 429, ("refused", None)),
        ("client-gone", 0, ("disconnected", None)),
    ],
)
def test_an_answer_of_a_node_ends_the_spans_by_its_outcome(
    traced, engine, monkeypatch, outcome, status, ending
):
    gate, writer = traced

    async def answered(*_):
        return ForwardResult("node", outcome, status)

    monkeypatch.setattr(gate.service, "answered_by_node", answered)
    gate.ask(f"traceparent: {CARRIER}")
    spans = by_operation(writer.wait(3))
    for name in ("gate.request", "gate.forward"):
        assert (spans[name]["outcome"], spans[name].get("error_kind")) == ending
    assert engine.seen == []


def test_a_client_that_leaves_ends_the_spans_as_disconnected(traced, engine):
    gate, writer = traced
    engine.hold.clear()
    with gate.send() as client:
        assert client.recv(65536)
    records = writer.wait(3)
    assert [r["outcome"] for r in records] == ["ok", "disconnected", "disconnected"]


def test_no_byte_of_a_prompt_code_or_file_is_in_any_record(traced, engine):
    gate, writer = traced
    engine.answer = b"HTTP/1.1 200 OK\r\nX-A: 1\r\n\r\n" + "".join(SENTINELS).encode()
    for text in SENTINELS:
        answer = gate.ask("X-Job: O-A1", text=text, path="/v1/chat/completions?q=O-A1")
        assert "".join(SENTINELS).encode() in answer
    records = writer.wait(3 * len(SENTINELS))
    # Not in their own bytes, nor in the escaped form JSON would give them.
    for text in SENTINELS:
        for form in (text.encode(), json.dumps(text)[1:-1].encode()):
            assert form not in writer.raw
    assert b"O-A1" not in writer.raw and b"synthetic" not in writer.raw
    allowed = {"ts", "operation", "trace_id", "span_id"}
    allowed |= {"parent_span_id", "outcome", "error_kind", "duration_ns"}
    assert all(set(record) <= allowed for record in records)


def test_the_answer_is_byte_for_byte_the_same_with_telemetry_on_and_off(
    tmp_path, engine, monkeypatch
):
    """The compatibility headers with the answer's own IDs included."""
    monkeypatch.setattr(
        model_gate_compat, "uuid", SimpleNamespace(uuid4=lambda: "00000000-made-up-id")
    )
    monkeypatch.setattr(model_gate_compat.time, "time", lambda: 1_800_000_000.0)
    StandInWriter(tmp_path / "t", "gate")
    answers = []
    for directory in ("", str(tmp_path / "t")):
        monkeypatch.setenv("RAGON_TELEMETRY_DIR", directory)
        state = tmp_path / f"gate{len(answers)}"
        state.mkdir()
        gate = Gate(state, engine.port)
        assert (gate.service.telemetry is None) == (not directory)
        answers.append(gate.ask(f"traceparent: {CARRIER}", path="/v1/responses"))
        gate.stop()
        # With telemetry off a header of the client's goes on as it always did.
        assert (engine.carriers() == [f"traceparent: {CARRIER}"]) == (not directory)
    assert answers[0] == answers[1]
    assert answers[0].count(b"00000000-made-up-id") == 2


def test_the_gates_container_gets_the_socket_and_not_the_stored_traces(tmp_path, monkeypatch):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "s"))
    host = tmp_path / "s" / "dreamference" / "logs" / "telemetry"
    (tmp_path / "config.toml").write_text("[features]\ntelemetry = false\n")
    off = ModelGate.run_command(8000, "image")
    assert "RAGON_TELEMETRY_DIR" not in " ".join(off) and not host.exists()
    (tmp_path / "config.toml").write_text("[features]\ntelemetry = true\n")
    on = ModelGate.run_command(8000, "image")
    added = ModelGate.telemetry_mounts()
    at = on.index(added[1]) - 1
    assert on[at : at + len(added)] == added and on[:at] + on[at + len(added) :] == off
    assert added == [
        *("-v", f"{host}:/ragon-telemetry:ro"),
        *("--tmpfs", "/ragon-telemetry/traces:ro,size=4k"),
        *("-e", "RAGON_TELEMETRY_DIR=/ragon-telemetry"),
    ]
    assert (host / "traces").is_dir() and host.stat().st_mode & 0o777 == 0o700


def test_the_two_files_work_side_by_side_without_the_package(tmp_path):
    for source in model_gate.TELEMETRY_SOURCES:
        shutil.copyfile(source, tmp_path / source.name)
    code = (
        "import sys; sys.path.insert(0, sys.argv[1]); import model_gate_trace as t\n"
        "print(t.telemetry_producer.__name__, t.ModelGateTrace.load(sys.argv[1]).component)\n"
    )
    done = subprocess.run(
        [sys.executable, "-I", "-S", "-c", code, str(tmp_path)], capture_output=True, text=True
    )
    assert done.stdout.split() == ["telemetry_producer", "gate"], done.stderr
