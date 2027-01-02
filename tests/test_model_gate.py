"""The model gate: its rules, the proxy, the host's side and `server start`.

The model gate (specs/DREAMFERENCE_RAGON_SWE_BENCH.md §18): its rules, the proxy itself in
front of a stand-in model server on scratch loopback ports, the host's side (container, pause,
resume) and `server start` putting the engine behind it.

Nothing here touches the model server or Docker of the machine running the suite: the stand-in
server and the gate bind 127.0.0.1 on ports the kernel picks, and every `docker` call is faked.
"""

import asyncio
import contextlib
import http.client
import io
import itertools
import json
import os
import shutil
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest
from conftest import REAL_GATE_PROBE

from dreamference import __version__
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware import get_model_launch_overrides
from dreamference.vllm_server import model_gate, model_gate_service
from dreamference.vllm_server.model_gate import ENGINE_BIND_ADDRESS, ModelGate
from dreamference.vllm_server.model_gate_exec_registry import FEATURE_FILE
from dreamference.vllm_server.model_gate_guard import ModelGateGuard as GateGuard
from dreamference.vllm_server.model_gate_service import (
    PAUSE_FILE,
    RUN_FILE,
    STALE_S,
    ModelGateService,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
from tests.test_node_report import end_process

# These tests answer `subprocess.run` themselves, the question for the air-gap level included.
pytestmark = pytest.mark.usefixtures("airgap_off")

SERVICE = Path(model_gate.__file__).with_name("model_gate_service.py")


def write(directory: Path, name: str, record) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    (directory / name).write_text(
        record if isinstance(record, str) else json.dumps(record), encoding="utf-8"
    )


def run_record(**overrides):
    record = {
        "run": "n1-default",
        "id": "abc",
        "label": "run-a",
        "networks": ["10.200.0.0/16"],
        "done": 37,
        "total": 100,
        "eta_s": 9 * 3600,
        "heartbeat": time.time(),
    }
    record.update(overrides)
    return record


# -- the rules ------------------------------------------------------------------------------------


def test_the_gate_is_open_without_a_live_run(tmp_path):
    assert ModelGateService.state(str(tmp_path))["state"] == "open"
    write(tmp_path, RUN_FILE, "{not json")
    assert ModelGateService.state(str(tmp_path))["state"] == "open"
    # A run that died without cleaning up stops refreshing its heartbeat: the gate opens by itself.
    write(tmp_path, RUN_FILE, run_record(heartbeat=time.time() - STALE_S - 1))
    state = ModelGateService.state(str(tmp_path))
    assert state["state"] == "open" and state["stale"] == "n1-default"
    # A record that names no network could not tell the run's requests apart: never closed.
    write(tmp_path, RUN_FILE, run_record(networks=[]))
    assert ModelGateService.state(str(tmp_path))["state"] == "open"


def test_a_record_without_a_heartbeat_or_a_list_of_networks_leaves_it_open(tmp_path):
    for broken in (
        run_record(heartbeat=None),
        run_record(heartbeat="now"),
        run_record(networks="10.200.0.0/16"),
        run_record(networks={"subnet": "10.200.0.0/16"}),
    ):
        write(tmp_path, RUN_FILE, broken)
        state = ModelGateService.state(str(tmp_path))
        assert state["state"] == "open" and state["stale"] == "n1-default", broken


def test_a_live_run_closes_it_and_a_pause_opens_it(tmp_path):
    write(tmp_path, RUN_FILE, run_record())
    state = ModelGateService.state(str(tmp_path))
    assert state["state"] == "closed" and state["run"] == "n1-default" and state["id"] == "abc"
    assert state["message"] == (
        "The model is running a benchmark (run-a, 37/100 done, about 9 h left). "
        "Try later or run `ragon-admin night pause`."
    )
    write(tmp_path, PAUSE_FILE, {"since": time.time() - 10, "until": time.time() + 600})
    assert ModelGateService.state(str(tmp_path))["state"] == "paused"
    write(tmp_path, PAUSE_FILE, {"since": time.time() - 10, "until": time.time() - 1})
    assert ModelGateService.state(str(tmp_path))["state"] == "closed"


@pytest.mark.parametrize(
    "seconds, text",
    [
        (None, None),
        (30, "about 1 min left"),
        (40 * 60, "about 40 min left"),
        (85 * 60, "about 1 h 25 min left"),
        (9 * 3600 + 600, "about 9 h left"),
        (2 * 3600 + 2 * 60, "about 2 h left"),
    ],
)
def test_the_eta_reads_like_a_person_would_say_it(seconds, text):
    assert ModelGateService.describe_eta(seconds) == text


def test_the_message_names_the_run_when_there_is_no_label_or_eta_yet():
    message = ModelGateService.message({"run": "acc-25", "done": 0, "total": 24, "eta_s": None})
    assert message == (
        "The model is running a benchmark (SWE-bench run acc-25, 0/24 done). "
        "Try later or run `ragon-admin night pause`."
    )


def test_the_message_keeps_the_shape_the_signal_bridge_reads():
    # The Signal bridge recognises a refused question by this text inside Codex's error and relays
    # what is in the parentheses (ragon-rs/signal/src/bridge.rs, `benchmark_holds_model`; SIGNAL
    # §17.3). Rewording it here means changing the bridge too, or it falls back to the raw error.
    message = ModelGateService.message(
        {"label": "run-a", "done": 37, "total": 100, "eta_s": 9 * 3600}
    )
    assert message.startswith("The model is running a benchmark (")
    details = message[len("The model is running a benchmark (") : message.index(").")]
    assert details == "run-a, 37/100 done, about 9 h left"
    assert ModelGateService.refusal({"message": message})["error"]["message"] == message


def test_only_the_runs_network_and_read_only_probes_pass_a_closed_gate():
    closed = {"state": "closed", "networks": ["172.30.0.0/16"]}
    assert ModelGateService.allows(closed, "172.30.0.5", "POST", "/v1/responses")
    assert ModelGateService.allows(closed, "::ffff:172.30.0.5", "POST", "/v1/chat/completions")
    for peer in ("127.0.0.1", "172.17.0.2", "192.168.50.106", "172.31.0.5"):
        assert not ModelGateService.allows(closed, peer, "POST", "/v1/responses")
    for path in (
        "/v1/models",
        "/v1/models/RadixArk/Qwen",
        "/metrics",
        "/health",
        "/get_model_info",
    ):
        assert ModelGateService.allows(closed, "127.0.0.1", "GET", path)
    # Reads that run the model, and anything that is not a read, are refused.
    assert not ModelGateService.allows(closed, "127.0.0.1", "GET", "/health_generate")
    assert not ModelGateService.allows(closed, "127.0.0.1", "POST", "/v1/models")
    assert not ModelGateService.allows(closed, "127.0.0.1", "POST", "/generate")
    for state in ({"state": "open"}, {"state": "paused", "networks": ["172.30.0.0/16"]}):
        assert ModelGateService.allows(state, "127.0.0.1", "POST", "/v1/responses")


def test_a_network_or_peer_the_gate_cannot_read_admits_nobody(tmp_path):
    # 3232235777 is 192.168.1.1 as a number: only text names a network. A subnet written with
    # its host bits set still names the subnet.
    write(tmp_path, RUN_FILE, run_record(networks=["not a network", 3232235777, "10.200.0.1/16"]))
    state = ModelGateService.state(str(tmp_path))
    assert state["state"] == "closed"
    assert state["networks"] == ["not a network", "3232235777", "10.200.0.1/16"]
    assert ModelGateService.allows(state, "10.200.3.4", "POST", "/v1/responses")
    for peer in ("192.168.1.1", "203.0.113.5", "", "unix", "10.200.3.4:8000"):
        assert not ModelGateService.allows(state, peer, "POST", "/v1/responses"), peer


def test_read_only_means_a_get_or_head_of_a_listed_path_and_nothing_beside_it():
    closed = {"state": "closed", "networks": ["172.30.0.0/16"]}
    for method in ("GET", "HEAD"):
        for path in ("/health", "/v1/models", "/v1/models/stand-in"):
            assert ModelGateService.allows(closed, "127.0.0.1", method, path), (method, path)
    for method, path in (
        ("GET", "/v1/modelsx"),
        ("GET", "/v1/models_admin"),
        ("PUT", "/health"),
        ("OPTIONS", "/v1/models"),
    ):
        assert not ModelGateService.allows(closed, "127.0.0.1", method, path), (method, path)


def test_a_head_that_is_not_an_http_1_request_is_not_parsed():
    for head in (
        b"GET /v1/models HTTP/2.0\r\n\r\n",
        b"GET /v1/models SPDY/3\r\n\r\n",
        b"GET /v1/models\r\n\r\n",
        b"GET /v1/models HTTP/1.1\r\nHost: x\r\nno colon here\r\n\r\n",
    ):
        assert ModelGateService.parse_head(head) is None, head


def test_a_request_head_is_rewritten_to_one_request_per_connection():
    head = (
        b"POST /v1/responses HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\nKeep-Alive: 5\r\n"
        b"Content-Length: 2\r\n\r\n"
    )
    assert ModelGateService.rewrite_head(head) == (
        b"POST /v1/responses HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\nConnection: close\r\n\r\n"
    )
    method, path, headers = ModelGateService.parse_head(
        b"GET http://h:8000/v1/models?x=1 HTTP/1.1\r\nA: b\r\n\r\n"
    )
    assert (method, path, headers) == ("GET", "/v1/models", [(b"a", b"b")])
    assert ModelGateService.parse_head(b"garbage\r\n\r\n") is None


def test_a_url_in_the_query_does_not_make_a_path_read_only():
    # The engine serves the origin-form path, so the gate must decide on it too: read as an
    # absolute URL, this one was `/v1/models` and passed a closed gate from anywhere.
    closed = {"state": "closed", "networks": ["172.30.0.0/16"]}
    for target in (b"/health_generate?u=http://x/v1/models", b"/flush_cache?http://x/health"):
        method, path, _ = ModelGateService.parse_head(b"GET " + target + b" HTTP/1.1\r\n\r\n")
        assert path == target.decode().split("?", 1)[0]
        assert not ModelGateService.allows(closed, "203.0.113.5", method, path)


# -- the proxy, live on loopback ------------------------------------------------------------------


class StandIn(BaseHTTPRequestHandler):
    """A stand-in model server: /v1/models, and a chat endpoint that streams SSE."""

    protocol_version = "HTTP/1.1"
    seen = []  # noqa: RUF012
    second_chunk = threading.Event()

    def log_message(self, *args):
        pass

    def do_GET(self):
        StandIn.seen.append(("GET", self.path, self.headers.get("Connection")))
        body = json.dumps({"data": [{"id": "stand-in", "max_model_len": 4096}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-Ragon-Node-Id", "engine-claim")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            body = b""
            while True:
                size = int(self.rfile.readline().strip(), 16)
                if size == 0:
                    self.rfile.readline()
                    break
                body += self.rfile.read(size)
                self.rfile.readline()
        else:
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        StandIn.seen.append(("POST", self.path, self.headers.get("Connection"), body))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(b'data: {"delta": "one"}\n\n')
        self.wfile.flush()
        # The second chunk is sent only once the client has seen the first: a gate that buffered
        # the stream would deadlock here, and the test would time out.
        StandIn.second_chunk.wait(10)
        self.wfile.write(b'data: {"delta": "two"}\n\ndata: [DONE]\n\n')
        self.wfile.flush()
        self.close_connection = True


@pytest.fixture
def live(tmp_path):
    """A stand-in model server and the gate in front of it, both on scratch loopback ports."""
    StandIn.seen = []
    StandIn.second_chunk = threading.Event()
    upstream = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    state_dir = tmp_path / "gate"
    state_dir.mkdir()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0), ("127.0.0.1", upstream.server_address[1]), str(state_dir)
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    yield {"port": port, "state": state_dir, "upstream": upstream}
    stop_gate(loop, thread, service)
    upstream.shutdown()
    upstream.server_close()


def stop_gate(loop, thread, service):
    """Stop the gate and close its loop once the connections it still holds are finished.

    Stopping the loop alone left a handler suspended on it: the garbage collector finished it
    during some later test, on a closed loop, and pytest reported that test's unraisable
    `RuntimeError: Event loop is closed` (one run in three of this file).
    """
    loop.call_soon_threadsafe(service.server.close)
    loop.call_soon_threadsafe(loop.stop)
    thread.join(10)

    async def finish():
        pending = asyncio.all_tasks() - {asyncio.current_task()}
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)

    loop.run_until_complete(finish())
    loop.close()


def post(
    port, path="/v1/chat/completions", body=b'{"model": "stand-in", "stream": true}', headers=None
):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=body,
        method="POST",
        headers={"Content-Type": "application/json", **(headers or {})},
    )
    return urllib.request.urlopen(request, timeout=10)


def test_an_open_gate_streams_through_without_buffering(live):
    with post(live["port"]) as response:
        assert response.status == 200
        first = response.readline() + response.readline()
        assert first == b'data: {"delta": "one"}\n\n'
        StandIn.second_chunk.set()
        assert response.read() == b'data: {"delta": "two"}\n\ndata: [DONE]\n\n'
    method, path, connection, body = StandIn.seen[-1]
    assert (method, path, body) == (
        "POST",
        "/v1/chat/completions",
        b'{"model": "stand-in", "stream": true}',
    )
    assert connection == "close"  # one request per connection, whatever the client asked


def responses_body(**fields):
    return json.dumps({"model": "stand-in", "stream": True, "input": "hi", **fields}).encode()


def test_a_responses_body_that_asks_nothing_reaches_the_engine_byte_for_byte(live):
    # Codex's own metadata, as every request carries it, and nothing of the loop guard's: what
    # SWE-bench and Night Shift send by default.
    body = responses_body(client_metadata={"thread_id": "t1", "turn_id": "u1"})
    StandIn.second_chunk.set()
    with post(live["port"], path="/v1/responses", body=body) as response:
        assert b"[DONE]" in response.read()
    assert StandIn.seen[-1][3] == body


def test_the_loop_guards_cap_and_sampling_arm_reach_the_engine_as_fields(live):
    metadata = {
        "ragon_surface": "phone",
        "ragon_max_output_tokens": "4096",
        "ragon_sampling": "nonthinking",
    }
    with post(
        live["port"], path="/v1/responses", body=responses_body(client_metadata=metadata)
    ) as response:
        # Still streamed: the first chunk arrives before the engine sends the second.
        assert response.readline() + response.readline() == b'data: {"delta": "one"}\n\n'
        StandIn.second_chunk.set()
        assert b"[DONE]" in response.read()
    sent = json.loads(StandIn.seen[-1][3])
    assert sent["max_output_tokens"] == 4096
    assert {
        key: sent[key] for key in ("temperature", "top_p", "top_k", "min_p", "presence_penalty")
    } == {"temperature": 0.7, "top_p": 0.8, "top_k": 20, "min_p": 0.0, "presence_penalty": 1.5}
    assert sent["client_metadata"] == metadata and sent["input"] == "hi"


def test_without_adapters_a_responses_body_the_guard_cannot_read_whole_streams_through(
    live, monkeypatch
):
    # Above the gate's read limit: passed on untouched, as before the guard, never refused.
    monkeypatch.setattr(model_gate_service, "BODY_LIMIT", 16)
    body = responses_body(client_metadata={"ragon_max_output_tokens": "4096"})
    StandIn.second_chunk.set()
    with post(live["port"], path="/v1/responses", body=body) as response:
        assert response.status == 200 and b"[DONE]" in response.read()
    assert StandIn.seen[-1][3] == body
    # A chunked body, which Codex never sends, streams through too.
    with socket.create_connection(("127.0.0.1", live["port"]), timeout=10) as client:
        client.sendall(
            b"POST /v1/responses HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n"
            b"5\r\nhello\r\n0\r\n\r\n"
        )
        while client.recv(65536):
            pass
    assert StandIn.seen[-1][3] == b"hello"


def test_a_value_the_client_set_wins_over_the_loop_guard():
    body = responses_body(
        max_output_tokens=100,
        temperature=0.0,
        client_metadata={"ragon_max_output_tokens": "4096", "ragon_sampling": "nonthinking"},
    )
    sent, note = GateGuard.rewrite(body)
    record = json.loads(sent)
    assert (
        record["max_output_tokens"] == 100
        and record["temperature"] == 0.0
        and record["top_p"] == 0.8
    )
    assert (
        note
        == "loop guard (?): sampling=nonthinking (top_p, top_k, min_p, presence_penalty, repetition_penalty)"
    )


@pytest.mark.parametrize(
    "body",
    [
        b"not json",
        b"[1, 2]",
        responses_body(),
        responses_body(client_metadata="x"),
        responses_body(client_metadata={"ragon_max_output_tokens": "lots"}),
        responses_body(client_metadata={"ragon_max_output_tokens": "8"}),
        responses_body(client_metadata={"ragon_sampling": "greedy"}),
    ],
)
def test_a_body_the_loop_guard_cannot_read_or_that_asks_nothing_is_left_alone(body):
    assert GateGuard.rewrite(body) == (body, None)


def test_only_responses_bodies_are_read_for_the_loop_guard():
    assert GateGuard.applies("POST", "/v1/responses")
    assert GateGuard.applies("POST", "/v1/responses?x=1")
    assert not GateGuard.applies("GET", "/v1/responses")
    assert not GateGuard.applies("POST", "/v1/chat/completions")


def test_a_closed_gate_refuses_others_with_the_runs_name_and_eta(live):
    write(live["state"], RUN_FILE, run_record())
    with pytest.raises(urllib.error.HTTPError) as refused:
        post(live["port"], path="/v1/responses", body=b"x" * 200_000)
    error = refused.value
    assert error.code == 503
    assert (
        error.headers["Retry-After"] == "0" and error.headers["Content-Type"] == "application/json"
    )
    assert json.loads(error.read()) == {
        "error": {
            "message": "The model is running a benchmark (run-a, 37/100 done, about 9 h left). "
            "Try later or run `ragon-admin night pause`.",
            "type": "service_unavailable",
            "code": "benchmark_running",
            "param": None,
        }
    }
    assert not [entry for entry in StandIn.seen if entry[0] == "POST"], "the engine never saw it"
    # Read-only probes still pass: the launcher can start and say what the model is.
    with urllib.request.urlopen(
        f"http://127.0.0.1:{live['port']}/v1/models", timeout=10
    ) as response:
        assert json.load(response)["data"][0]["id"] == "stand-in"


def test_the_runs_own_requests_and_a_pause_pass_a_closed_gate(live):
    # The suite's client is on loopback; naming loopback as the run's network plays the run.
    write(live["state"], RUN_FILE, run_record(networks=["127.0.0.0/8"]))
    StandIn.second_chunk.set()
    with post(live["port"]) as response:
        assert response.status == 200 and b"[DONE]" in response.read()
    write(live["state"], RUN_FILE, run_record())
    write(live["state"], PAUSE_FILE, {"since": time.time(), "until": time.time() + 60})
    with post(live["port"]) as response:
        assert response.status == 200 and b"[DONE]" in response.read()


def exchange(port, request, timeout=10):
    """Sends one raw request and reads the answer until the gate closes the connection."""
    with socket.create_connection(("127.0.0.1", port), timeout=timeout) as client:
        client.sendall(request)
        answer = b""
        while chunk := client.recv(65536):
            answer += chunk
    return answer


def test_a_closed_gate_answers_a_head_with_a_head_and_a_post_to_its_probe_with_a_refusal(live):
    write(live["state"], RUN_FILE, run_record())
    head, body = exchange(live["port"], b"HEAD /v1/responses HTTP/1.1\r\nHost: x\r\n\r\n").split(
        b"\r\n\r\n", 1
    )
    assert head.startswith(b"HTTP/1.1 503 ") and b"\r\nRetry-After: 0" in head
    assert body == b"", "a HEAD answer carries no body"
    # Only a GET or HEAD reads the probe; anything else is an ordinary request and is refused.
    answer = exchange(
        live["port"], b"POST /ragon-gate HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n"
    )
    assert answer.startswith(b"HTTP/1.1 503 ")
    assert StandIn.seen == []


def test_a_closed_gate_reads_a_large_body_before_it_refuses(live):
    """Closing on an unread body resets the connection; the client must see the 503."""
    write(live["state"], RUN_FILE, run_record())
    with pytest.raises(urllib.error.HTTPError) as refused:
        post(live["port"], path="/v1/responses", body=b"x" * (32 << 20))
    assert refused.value.code == 503


def test_a_closed_gate_refuses_a_client_waiting_for_100_continue_at_once(live):
    write(live["state"], RUN_FILE, run_record())
    started = time.monotonic()
    answer = exchange(
        live["port"],
        b"POST /v1/responses HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\n"
        b"Content-Length: 1000\r\n\r\n",
        timeout=5,
    )
    assert answer.startswith(b"HTTP/1.1 503 ") and time.monotonic() - started < 5


def test_a_chunked_request_body_reaches_the_engine_whole(live):
    StandIn.second_chunk.set()
    with socket.create_connection(("127.0.0.1", live["port"]), timeout=10) as client:
        client.sendall(
            b"POST /v1/completions HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n"
            b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
        )
        answer = b""
        while chunk := client.recv(65536):
            answer += chunk
    assert answer.startswith((b"HTTP/1.0 200", b"HTTP/1.1 200"))
    assert StandIn.seen[-1][3] == b"hello world"


def _drain_ready(client: socket.socket) -> bytes:
    client.setblocking(False)
    chunks = []
    with contextlib.suppress(BlockingIOError, OSError):
        while chunk := client.recv(65536):
            chunks.append(chunk)
    client.setblocking(True)
    client.settimeout(10)
    return b"".join(chunks)


def test_a_kept_alive_connection_cannot_carry_a_second_request_past_the_gate(live):
    StandIn.second_chunk.set()
    with socket.create_connection(("127.0.0.1", live["port"]), timeout=10) as client:
        client.sendall(b"GET /v1/models HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n")
        time.sleep(0.3)
        answer = _drain_ready(client) if sys.platform == "win32" else b""
        # The gate closes meanwhile; the client tries the same connection again.
        write(live["state"], RUN_FILE, run_record())
        with contextlib.suppress(OSError):
            client.sendall(b"POST /v1/responses HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}")
        try:
            while chunk := client.recv(65536):
                answer += chunk
        except OSError:
            pass
    assert answer.count(b"HTTP/1.") == 1, "one answer, to the first request only"
    assert not [entry for entry in StandIn.seen if entry[0] == "POST"]


def test_the_client_is_told_to_close_whatever_the_engine_says(tmp_path):
    """An engine that ignored `Connection: close` must still not get a pooled connection."""
    upstream = socket.socket()
    upstream.bind(("127.0.0.1", 0))
    upstream.listen(1)

    def keep_alive():
        connection, _ = upstream.accept()
        connection.recv(65536)
        connection.sendall(
            b"HTTP/1.1 100 Continue\r\n\r\n"
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\nok"
        )
        time.sleep(2)  # and keeps the connection open
        connection.close()

    threading.Thread(target=keep_alive, daemon=True).start()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0), ("127.0.0.1", upstream.getsockname()[1]), str(tmp_path)
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=10) as client:
            client.sendall(b"POST /v1/responses HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}")
            answer = b""
            while not answer.endswith(b"ok"):
                answer += client.recv(65536)
    finally:
        stop_gate(loop, thread, service)
        upstream.close()
    interim, final = answer.split(b"\r\n\r\n", 1)[0], answer.split(b"\r\n\r\n", 1)[1]
    assert interim == b"HTTP/1.1 100 Continue"
    head, _, text = final.partition(b"\r\n\r\n")
    # /v1/responses answers carry Codex's limit headers (model_gate_compat.py).
    assert head.startswith(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n")
    assert b"x-codex-credits-unlimited: true" in head and text == b"ok"


def test_a_gate_whose_engine_is_down_says_so(live):
    live["upstream"].shutdown()
    live["upstream"].server_close()
    with pytest.raises(urllib.error.HTTPError) as failed:
        post(live["port"])
    assert failed.value.code == 502
    assert "not answering behind its gate" in json.loads(failed.value.read())["error"]["message"]


def test_model_probe_identity_comes_from_the_gate_and_never_the_engine(live):
    port = live["port"]
    for path in ("/v1/models", "/metrics"):
        with urllib.request.urlopen(f"http://localhost:{port}{path}", timeout=10) as response:
            assert response.headers.get_all("X-Ragon-Node-Id") is None

    write(live["state"], "node.json", {"node_id": "node-a"})
    for path in ("/v1/models", "/metrics"):
        with urllib.request.urlopen(f"http://localhost:{port}{path}", timeout=10) as response:
            assert response.headers.get_all("X-Ragon-Node-Id") == ["node-a"]


def test_the_probe_answers_from_the_gate_itself(live, monkeypatch):
    monkeypatch.setattr(ModelGate, "probe", REAL_GATE_PROBE)
    write(live["state"], RUN_FILE, run_record())
    state = ModelGate.probe(f"http://127.0.0.1:{live['port']}")
    assert state["state"] == "closed" and state["run"] == "n1-default"
    assert not [entry for entry in StandIn.seen if entry[1] == "/ragon-gate"]
    # An engine without a gate answers that path 404: no gate.
    assert ModelGate.probe(f"http://127.0.0.1:{live['upstream'].server_address[1]}") is None


def test_the_service_runs_on_its_own_as_the_container_runs_it(claim, tmp_path):
    """The file is copied into the engine's image and run there, without the package."""
    copy = tmp_path / "model_gate_service.py"
    copy.write_text(SERVICE.read_text(encoding="utf-8"), encoding="utf-8")
    # The adapter rules, the guard, the TLS port, the credential check and the compat answers travel beside it.
    for helper in (
        "model_gate_adapters.py",
        "model_gate_metrics.py",
        "model_gate_guard.py",
        "model_gate_tls.py",
        "model_gate_listener.py",
        "model_gate_door.py",
        "model_gate_auth.py",
        "model_gate_compat.py",
        "model_gate_placement.py",
        "model_gate_control_access.py",
        "model_gate_exec_harness.py",
        "model_gate_exec_entry.py",
        "model_gate_exec_registry.py",
        "model_gate_relay.py",
        "model_gate_relay_link.py",
        "model_gate_router.py",
        "model_gate_control.py",
        "model_gate_pause.py",
        "model_gate_managed.py",
        "model_gate_turns.py",
        "model_gate_heard.py",
        "model_gate_cloud.py",
    ):
        (tmp_path / helper).write_text(
            SERVICE.with_name(helper).read_text(encoding="utf-8"), encoding="utf-8"
        )
    for helper in model_gate.PORT_SOURCES:
        shutil.copy(helper, tmp_path)
    port = claim()
    state = tmp_path / "state"
    write(state, RUN_FILE, run_record())
    process = subprocess.Popen(
        [
            sys.executable,
            "-I",
            "-S",  # no installed `dreamference`, as in the container (#3691)
            str(copy),
            "--listen",
            f"127.0.0.1:{port}",
            "--upstream",
            "127.0.0.1:9",
            "--state",
            str(state),
        ],
        cwd=str(tmp_path),
        stderr=subprocess.PIPE,
        text=True,
    )
    try:  # noqa: PLR1702
        for _ in range(100):
            try:
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{port}/ragon-gate", timeout=1
                ) as response:
                    assert json.load(response)["state"] == "closed"
                break
            except (urllib.error.URLError, ConnectionError):
                time.sleep(0.05)
        else:
            pytest.fail("the gate never answered")
        with pytest.raises(urllib.error.HTTPError) as refused:
            post(port, path="/v1/responses")
        assert refused.value.code == 503
    finally:
        _, errors = end_process(process)
    assert "refused POST /v1/responses" in errors
    for word in ("Uvicorn running", "started server", "ready", "listening on"):
        assert word not in errors, (
            "the model loading monitor would take the gate's log for the engine's"
        )


# -- the host's side ------------------------------------------------------------------------------


def test_the_gate_container_serves_the_public_port_in_front_of_loopback():
    command = ModelGate.run_command(8000, "lmsysorg/sglang@sha256:abc")
    assert command[:3] == ["docker", "run", "-d"]
    assert command[command.index("--name") + 1] == "dreamference-gate-8000"
    assert command[command.index("--network") + 1] == "host"
    assert command[command.index("--restart") + 1] == "unless-stopped"
    assert f"{model_gate.GATE_DIR}:/ragon-gate:ro" in command
    assert command[command.index("--entrypoint") + 1] == "python3"
    assert command[command.index("--listen") + 1] == "0.0.0.0:8000"
    assert command[command.index("--upstream") + 1] == "127.0.0.1:18000"
    assert ModelGate.engine_port(60000) == 50000


def test_rewriting_gate_identity_reports_the_repair(monkeypatch, tmp_path, capsys):
    from dreamference.node.node_identity import NodeIdentity

    gate = tmp_path / "gate"
    gate.mkdir()
    monkeypatch.setattr(model_gate, "GATE_DIR", gate)
    own = NodeIdentity.ensure()
    target = gate / model_gate.NODE_FILE
    target.write_text(json.dumps({"node_id": "11111111-1111-4111-8111-111111111111"}))

    ModelGate.write_node_info()

    assert json.loads(target.read_text())["node_id"] == own
    assert "Repaired the model gate's node identity" in capsys.readouterr().err
    ModelGate.write_node_info()
    assert not capsys.readouterr().err


def test_starting_the_gate_copies_the_service_beside_its_state(monkeypatch):
    calls = []
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **kwargs: (
            calls.append(command) or subprocess.CompletedProcess(command, 0, "", "")
        ),
    )
    asked = []
    monkeypatch.setattr(
        ModelGate,
        "probe",
        classmethod(
            lambda cls, host, timeout=2.0: asked.append(host) or {"gate": "ragon", "state": "open"}
        ),
    )
    assert ModelGate.start(8000, "image")
    import runpy

    staged_policy = runpy.run_path(str(model_gate.GATE_DIR / "model_gate_usage_policy.py"))
    policy = staged_policy["read_policy"](model_gate.GATE_DIR)
    assert (model_gate.GATE_DIR / "usage_periods.py").is_file()
    assert policy["version"] == 2
    assert policy["settings"]["default"] == {"day": None, "month": None}
    assert (model_gate.GATE_DIR / "model_gate_service.py").read_text() == SERVICE.read_text()
    staged = (
        "model_gate_adapters.py",
        "model_gate_guard.py",
        "model_gate_auth.py",
        "model_gate_metrics.py",
    )
    for rules in (
        *staged,
        "model_gate_placement.py",
        "model_gate_router.py",
        "model_gate_pause.py",
        "model_gate_managed.py",
        "model_gate_turns.py",
        "model_gate_heard.py",
        "model_gate_cloud.py",
    ):
        assert (model_gate.GATE_DIR / rules).read_text() == SERVICE.with_name(rules).read_text()
    assert calls[0] == ["docker", "rm", "-f", "dreamference-gate-8000"]
    assert calls[1][:3] == ["docker", "run", "-d"]
    assert asked == ["http://127.0.0.1:8000"]  # started is not enough: it must answer


def test_a_model_start_during_a_gate_restart_keeps_its_build_and_seats(monkeypatch):
    """The restart is held where it writes; the start writes its whole document meanwhile (#7123)."""
    served = model_gate.GATE_DIR / model_gate.SERVED_FILE
    served.parent.mkdir(parents=True, exist_ok=True)
    served.write_text('{"version": "1", "build": "old", "seats": 1}')
    write = ModelGate._write
    started = {}

    def start_first(path, record):
        if not started:
            started["build"] = "new@abc"
            ModelGate.write_served("new", "abc")
            started.update(json.loads(served.read_text()))
        write(path, record)

    monkeypatch.setattr(ModelGate, "_write", start_first)
    ModelGate.write_gate_version()
    assert started["build"] == "new@abc"
    assert json.loads(served.read_text()) == started


def _gate_race_docker(running, restart_at_run, release_restart):
    def docker(command, **_kwargs):
        status = 0
        if command[:2] == ["docker", "rm"]:
            status = 0 if running.pop(command[-1], None) is not None else 1
        elif command[:2] == ["docker", "run"]:
            container = command[command.index("--name") + 1]
            if "restart-image" in command:
                restart_at_run.set()
                assert release_restart.wait(10)
                image = "restart-image"
            else:
                image = "start-image"
                assert image in command
            assert container not in running
            running[container] = image
        return subprocess.CompletedProcess(command, status, "", "")

    return docker


def test_model_start_and_gate_restart_share_the_replacement_lock(monkeypatch):
    from concurrent.futures import ThreadPoolExecutor

    import dreamference
    from dreamference.config.file_lock import FileLock

    port = 8215
    name = ModelGate.container_name(port)
    running = {name: "old-image"}
    restart_at_run = threading.Event()
    release_restart = threading.Event()
    start_at_lock = threading.Event()
    holding = FileLock.holding

    @contextlib.contextmanager
    def observe_lock(path, **kwargs):
        if threading.current_thread().name.endswith("_1") and path.name == model_gate.CHANGE_LOCK:
            start_at_lock.set()
        with holding(path, **kwargs):
            yield

    monkeypatch.setattr(FileLock, "holding", observe_lock)
    monkeypatch.setattr(
        subprocess, "run", _gate_race_docker(running, restart_at_run, release_restart)
    )
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, *a, **kw: {"gate": "ragon"}))
    for sidecar in ("start_accounts", "start_web", "start_app_server", "follow_nodes"):
        monkeypatch.setattr(ModelGate, sidecar, lambda *args: None)

    model = "qwen3.8-27b-nvfp4-dflash2"
    manager = VLLMServerManager()
    launch = {"port": port, "docker_image": "start-image", "model": model}
    command = ["docker", "run"]
    monkeypatch.setattr(dreamference, "__version__", "restart-version")
    with ThreadPoolExecutor(max_workers=2) as threads:
        restart = threads.submit(ModelGate.replace, port, "restart-image")
        try:
            assert restart_at_run.wait(10)
            with pytest.raises(BlockingIOError), ModelGate.changing(wait_s=0.0):
                pytest.fail("the gate restart did not hold the replacement lock")
            monkeypatch.setattr(dreamference, "__version__", "start-version")
            start = threads.submit(manager._take_public_port, command, launch, "abc", True)
            assert start_at_lock.wait(10)
            assert running == {}
        finally:
            release_restart.set()
        assert restart.result()[0]
        assert start.result() is command

    claim = model_gate.GATE_DIR / "gate-version.json"
    assert json.loads(claim.read_text()) == {"version": "start-version"}
    served = model_gate.GATE_DIR / model_gate.SERVED_FILE
    assert json.loads(served.read_text())["build"].endswith("@abc")
    assert running == {name: "start-image"}


@pytest.mark.parametrize("auth", [False, True])
@pytest.mark.parametrize("removed", [False, True])
def test_start_without_a_gate_clears_its_version_only_after_removal(monkeypatch, auth, removed):
    from dreamference.node.node_settings import NodeSettings

    port = 8215
    claim = model_gate.GATE_DIR / "gate-version.json"
    claim.parent.mkdir(parents=True, exist_ok=True)
    claim.write_text('{"version": "old"}')

    def docker(command, **_kwargs):
        if command == ["docker", "ps", "--format", "{{.Names}}"]:
            names = "" if removed else ModelGate.container_name(port)
            return subprocess.CompletedProcess(command, 0, names, "")
        assert command == ["docker", "rm", "-f", ModelGate.container_name(port)]
        return subprocess.CompletedProcess(command, 0 if removed else 1)

    monkeypatch.setattr(subprocess, "run", docker)
    monkeypatch.setattr(NodeSettings, "auth_enforce", lambda: auth)
    manager = VLLMServerManager()
    if auth:
        with pytest.raises(SystemExit, match="engine was not started"):
            manager._refuse_without_gate(port)
    else:
        monkeypatch.setattr(ModelGate, "stop_web", lambda: None)
        manager._take_public_port(["docker", "run"], {"port": port, "api_key": None}, None, False)

    if removed:
        assert not claim.exists()
    else:
        assert json.loads(claim.read_text()) == {"version": "old"}


def _gate_restart(monkeypatch, run_status=0):
    """A gate that runs, and the Docker commands that its restart gives."""
    from dreamference.admin.update_power_actions import AdminUpdatePowerActions

    calls = []

    def run(command, **_kwargs):
        calls.append(command[:2])
        outputs = {"ps": "dreamference-gate-8215\n", "inspect": "sha256:gate-image []\n"}
        status = run_status if command[:2] == ["docker", "run"] else 0
        return subprocess.CompletedProcess(command, status, outputs.get(command[1], ""), "")

    monkeypatch.setattr(subprocess, "run", run)
    answers = classmethod(lambda cls, host, timeout: {"gate": "ragon"})
    monkeypatch.setattr(ModelGate, "probe", answers)
    return AdminUpdatePowerActions.update_restart({"which": "server"}), calls


@pytest.mark.parametrize("start", ["restart", "server"])
def test_a_gate_whose_version_cannot_be_written_serves_on(monkeypatch, start):
    """A write that fails ends the restart before the gate that serves is removed (#7123)."""
    served = model_gate.GATE_DIR / model_gate.SERVED_FILE
    served.parent.mkdir(parents=True, exist_ok=True)
    served.write_text('{"version": "1", "build": "m"}')

    write = ModelGate._write

    def full(path, record):
        if path.name in (model_gate.SERVED_FILE, "gate-version.json"):
            raise OSError(28, "No space left on device")
        write(path, record)

    monkeypatch.setattr(ModelGate, "_write", full)
    if start == "restart":
        result, calls = _gate_restart(monkeypatch)
        assert (result["ok"], result["fields"]["changed"]) == (False, False)
    else:
        calls = []
        monkeypatch.setattr(subprocess, "run", lambda command, **_kwargs: calls.append(command[:2]))
        with pytest.raises(OSError):
            ModelGate.replace(8215, "image")
    assert ["docker", "rm"] not in calls


def test_a_gate_that_did_not_start_leaves_no_version(monkeypatch):
    """Nothing runs then, so nothing says which version does (#7123)."""
    claim = model_gate.GATE_DIR / "gate-version.json"
    claim.parent.mkdir(parents=True, exist_ok=True)
    claim.write_text('{"version": "1"}')
    result, calls = _gate_restart(monkeypatch, run_status=125)
    assert result["ok"] is False
    assert ["docker", "run"] in calls
    assert not claim.exists()


@pytest.mark.parametrize("raises", [True, False])
def test_a_gate_that_cannot_be_removed_keeps_its_version(monkeypatch, raises):
    claim = model_gate.GATE_DIR / "gate-version.json"
    claim.parent.mkdir(parents=True, exist_ok=True)
    claim.write_text('{"version": "old"}')

    def docker(command, **_kwargs):
        if command[1] == "rm" and raises:
            raise OSError("Docker removal failed")
        return subprocess.CompletedProcess(command, 125, "", "old gate still exists")

    monkeypatch.setattr(subprocess, "run", docker)
    if raises:
        with pytest.raises(OSError, match="Docker removal failed"):
            ModelGate.replace(8215, "image")
    else:
        assert ModelGate.replace(8215, "image")[0] is False

    assert json.loads(claim.read_text()) == {"version": "old"}


def test_a_failed_gate_replacement_keeps_a_concurrent_successful_gates_version(monkeypatch):
    from concurrent.futures import ThreadPoolExecutor

    import dreamference
    from dreamference.config.file_lock import FileLock

    first_running = threading.Event()
    release_first = threading.Event()
    second_progress = threading.Event()
    holding = FileLock.holding

    @contextlib.contextmanager
    def observe_lock(path, **kwargs):
        if path.name == model_gate.CHANGE_LOCK and threading.current_thread().name.endswith("_1"):
            second_progress.set()
        with holding(path, **kwargs):
            yield

    def docker(command, **_kwargs):
        if command[:2] == ["docker", "run"] and "first-image" in command:
            first_running.set()
            assert release_first.wait(10)
            return subprocess.CompletedProcess(command, 125, "", "start failed")
        return subprocess.CompletedProcess(command, 0, "", "")

    def replace_second():
        try:
            return ModelGate.replace(8215, "second-image")
        finally:
            second_progress.set()

    monkeypatch.setattr(FileLock, "holding", observe_lock)
    monkeypatch.setattr(subprocess, "run", docker)
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, *a, **kw: {"gate": "ragon"}))
    monkeypatch.setattr(dreamference, "__version__", "first")
    with ThreadPoolExecutor(max_workers=2) as threads:
        first = threads.submit(ModelGate.replace, 8215, "first-image")
        try:
            assert first_running.wait(10)
            monkeypatch.setattr(dreamference, "__version__", "second")
            second = threads.submit(replace_second)
            assert second_progress.wait(10)
        finally:
            release_first.set()
        assert first.result()[0] is False
        assert second.result()[0] is True

    claim = model_gate.GATE_DIR / "gate-version.json"
    assert json.loads(claim.read_text()) == {"version": "second"}


@pytest.mark.parametrize(
    "gate_args", [[], ["--base-only"], ["--adapter-list", "adapters-8215.json"]]
)
@pytest.mark.parametrize("which_action", ["update", "services"])
@pytest.mark.parametrize("has_gate", [True, False])
def test_model_server_restart_uses_installed_server_lifecycle(
    monkeypatch, which_action, has_gate, gate_args
):
    from dreamference.admin.update_power_actions import AdminUpdatePowerActions
    from dreamference.node.node_identity import NodeIdentity

    name = "dreamference-gate-8215"
    calls = []

    def run(command, **_kwargs):
        calls.append(command)
        if command[:2] == ["docker", "ps"]:
            return subprocess.CompletedProcess(command, 0, f"{name}\n" if has_gate else "", "")
        if command[:2] == ["docker", "inspect"]:
            image = "sha256:gate-image"
            if "{{json .Args}}" in command[3]:
                image += " " + json.dumps(gate_args)
            return subprocess.CompletedProcess(command, 0, image + "\n", "")
        if command[0] == "systemctl":
            return subprocess.CompletedProcess(command, 1, "", "Unit not found")
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(
        ModelGate,
        "probe",
        classmethod(
            lambda cls, host, timeout: {"gate": "ragon"} if host.endswith(":8215") else None
        ),
    )
    monkeypatch.setattr(subprocess, "run", run)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "node"))
    served = model_gate.GATE_DIR / model_gate.SERVED_FILE  # of a start of another version
    served.parent.mkdir(parents=True, exist_ok=True)
    served.write_text('{"version": "1", "build": "m"}')
    if which_action == "update":
        result = AdminUpdatePowerActions.update_restart({"which": "server"})
    else:
        result = AdminUpdatePowerActions.services_restart(
            {"node": "node", "service": "model-server"}
        )

    assert result["ok"] is has_gate, result["summary"]
    assert result["fields"]["changed"] is has_gate
    if has_gate:
        assert calls[0][:2] == ["docker", "ps"]
        assert calls[1][:2] == ["docker", "inspect"]
        assert calls[2] == ["docker", "rm", "-f", name]
        (replacement,) = calls[3:]
        assert replacement[:3] == ["docker", "run", "-d"]
        assert replacement[replacement.index("--name") + 1] == name
        assert json.loads(served.read_text()) == {"version": "1", "build": "m"}
        claim = served.with_name("gate-version.json")
        assert json.loads(claim.read_text()) == {"version": __version__}
        assert "sha256:gate-image" in replacement
        assert ("--base-only" in replacement) == ("--base-only" in gate_args)
        assert ("--adapter-list" in replacement) == ("--adapter-list" in gate_args)
        if "--adapter-list" in gate_args:
            assert replacement[replacement.index("--adapter-list") + 1] == gate_args[1]
    else:
        assert json.loads(served.read_text()) == {"version": "1", "build": "m"}
        assert "ragon-admin server start" in result["summary"]
        assert len(calls) == 1
        assert calls[0][:2] == ["docker", "ps"]


def started_gate_command(monkeypatch):
    """The `docker run` of `ModelGate.start`, with Docker and the running gate stood in for."""
    calls = []
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **kwargs: (
            calls.append(command) or subprocess.CompletedProcess(command, 0, "", "")
        ),
    )
    monkeypatch.setattr(
        ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: {"gate": "ragon"})
    )
    assert ModelGate.start(8000, "image")
    (command,) = [call for call in calls if call[:2] == ["docker", "run"]]
    return command[: command.index("image")]


def flag_values(command, flag):
    return [value for name, value in itertools.pairwise(command) if name == flag]


def test_a_started_primary_serves_the_distribution_its_operator_staged(live, monkeypatch, tmp_path):
    distribution = tmp_path / "distribution"
    distribution.mkdir()
    asset = "Ragon-0.9.12-arm64.dmg"
    (distribution / asset).write_bytes(b"test installer")
    monkeypatch.setenv("RAGON_DESKTOP_DISTRIBUTION", str(distribution))
    command = started_gate_command(monkeypatch)

    # The service sees only what the container has: the variable from the command, and the folder
    # it names where the command mounts one.
    environment = dict(value.split("=", 1) for value in flag_values(command, "-e"))
    mounts = {
        target: (source, mode)
        for source, target, mode in (value.rsplit(":", 2) for value in flag_values(command, "-v"))
    }
    source, mode = mounts[environment["RAGON_DESKTOP_DISTRIBUTION"]]
    assert mode == "ro"
    monkeypatch.setenv("RAGON_DESKTOP_DISTRIBUTION", source)
    (live["state"] / "placement.json").write_text(
        '{"role":"primary","node_id":"P"}', encoding="utf-8"
    )
    url = f"http://127.0.0.1:{live['port']}/ragon/v1/desktop/{asset}"
    with urllib.request.urlopen(url, timeout=5) as response:
        assert response.read() == b"test installer"


@pytest.mark.parametrize("staged", [None, "", "relative", "missing", "with:colon", "file"])
def test_a_gate_without_a_usable_distribution_starts_without_one(
    monkeypatch, tmp_path, capsys, staged
):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "relative").mkdir()
    if sys.platform != "win32":  # Windows has no such name
        (tmp_path / "with:colon").mkdir()
    (tmp_path / "file").write_text("", encoding="utf-8")
    if staged is None:
        monkeypatch.delenv("RAGON_DESKTOP_DISTRIBUTION", raising=False)
    else:
        absolute = staged not in ("", "relative")
        monkeypatch.setenv(
            "RAGON_DESKTOP_DISTRIBUTION", str(tmp_path / staged) if absolute else staged
        )
    command = started_gate_command(monkeypatch)
    assert not any("desktop" in word.lower() for word in command)
    assert not (tmp_path / "missing").exists()
    assert ("RAGON_DESKTOP_DISTRIBUTION" in capsys.readouterr().out) == bool(staged)


def test_a_gate_that_never_answers_is_removed_so_the_engine_keeps_the_port(monkeypatch, capsys):
    calls = []
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **kwargs: (
            calls.append(command)
            or subprocess.CompletedProcess(command, 0, "OSError: [Errno 98] Address in use", "")
        ),
    )
    monkeypatch.setattr(model_gate, "START_WAIT_S", 0.05)
    monkeypatch.setattr(ModelGate, "sleep", staticmethod(lambda seconds: time.sleep(0.01)))
    assert not ModelGate.start(8000, "image")
    assert calls[-1] == ["docker", "rm", "-f", "dreamference-gate-8000"]
    assert (
        "did not answer on port 8000: OSError: [Errno 98] Address in use" in capsys.readouterr().out
    )


def test_pause_extends_from_its_start_and_resume_records_the_end():
    assert ModelGate.paused_until() is None
    first = ModelGate.pause(3600, now=1000.0)
    assert first == {"since": 1000.0, "until": 4600.0}
    extended = ModelGate.pause(7200, now=2000.0)
    assert extended == {"since": 1000.0, "until": 9200.0}  # one interval, not two
    assert ModelGate.resume(now=3000.0)
    assert ModelGate.pause_record() == {"since": 1000.0, "until": 3000.0}
    assert not ModelGate.resume(now=3500.0)
    assert ModelGate.pause(60, now=4000.0)["since"] == 4000.0  # a new pause after the old ended


def test_a_hold_removes_only_its_own_record():
    ModelGate.write_run(run_record(id="ours"))
    ModelGate.clear_run("someone-else")
    assert ModelGate.run_record()["id"] == "ours"
    ModelGate.clear_run("ours")
    assert ModelGate.run_record() is None
    assert ModelGate.state()["state"] == "open"


def test_status_says_when_no_gate_answers():
    lines = ModelGate.describe("http://localhost:8000")
    assert lines[0].startswith("Model gate: open")
    assert "No gate answers" in lines[1]


# -- `server start` puts the engine behind it -----------------------------------------------------


def test_behind_the_gate_the_engine_listens_on_loopback_at_the_internal_port(monkeypatch):
    mgr = VLLMServerManager()
    # Docker is a host fact; this test is about the launch flags, not about Docker being installed.
    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    gated = mgr.build_launch_command(model="qwen3.8-27b-nvfp4-dflash2", gate=True)
    plain = mgr.build_launch_command(model="qwen3.8-27b-nvfp4-dflash2")

    def flag(cmd, name):
        return cmd[len(cmd) - 1 - cmd[::-1].index(name) + 1]

    assert (flag(gated, "--host"), flag(gated, "--port")) == ("127.0.0.1", "18000")
    assert (flag(plain, "--host"), flag(plain, "--port")) == ("0.0.0.0", "8000")
    # Every client and the watchdog address the container by the public port's name.
    assert flag(gated, "--name") == "dreamference-vllm-8000"


def _quiet_start(monkeypatch, mgr, gate_starts):
    from dreamference.advisor.windows_service_manager import SERVICE_NAME, WindowsServiceManager
    from dreamference.hardware.hardware_telemetry import HardwareTelemetry
    from dreamference.vllm_server import psi_watchdog

    def query_service(operation, tool, *args, missing_ok=False):
        assert (operation, tool, args) == ("query", "sc.exe", ("query", SERVICE_NAME))
        assert missing_ok
        # The Windows Service Control Manager reports 1060 for an unregistered service.
        return subprocess.CompletedProcess([tool, *args], 1060, "", "")

    monkeypatch.setattr(WindowsServiceManager, "_run", staticmethod(query_service))
    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    monkeypatch.setattr(mgr, "ensure_docker_image", lambda image: True)
    monkeypatch.setattr(mgr, "check_host_safety", lambda: None)
    monkeypatch.setattr(mgr, "_evict_model_page_cache", lambda model: 0.0)
    monkeypatch.setattr(mgr, "ragon_serve_plan", lambda *a, **k: None)
    monkeypatch.setattr(mgr, "_reset_stale_compile_cache", lambda *a, **k: None)
    monkeypatch.setattr("dreamference.hardware.download_model", lambda *a, **k: True)
    # The template is read from the checkpoint in the HuggingFace cache, which the test's home lacks.
    monkeypatch.setattr(
        "dreamference.vllm_server.chat_template_patcher.ChatTemplatePatcher.prepare",
        classmethod(lambda cls, *a: Path("/nonexistent/chat_template.jinja")),
    )
    events = []
    # The image's file comes out of docker, which a test may not run; the patch has its own tests.
    monkeypatch.setattr(
        "dreamference.vllm_server.sglang_runtime_patcher.SGLangRuntimePatcher.prepare",
        classmethod(lambda cls, image, patches: events.append(("patch", image, len(patches)))),
    )
    monkeypatch.setattr(
        "dreamference.hardware.hardware_manager.HardwareManager.detect_gb10_hardware",
        classmethod(
            lambda cls: HardwareTelemetry(
                is_gb10=True,
                gpu_name="NVIDIA GB10",
                driver_version="0",
                arch="aarch64",
                total_unified_memory_gb=128.0,
                available_memory_gb=128.0,
                used_memory_gb=0.0,
                vram_gb=0.0,
            )
        ),
    )
    built = []
    monkeypatch.setattr(
        mgr,
        "build_launch_command",
        lambda **kwargs: built.append(kwargs) or ["docker", "run", "image"],
    )
    monkeypatch.setattr(
        ModelGate,
        "start",
        classmethod(
            lambda cls, port, image, adapters=None: events.append(("gate", port)) or gate_starts
        ),
    )
    monkeypatch.setattr(
        ModelGate, "remove", classmethod(lambda cls, port: events.append(("remove gate", port)))
    )
    monkeypatch.setattr(
        "subprocess.run",
        lambda command, **kwargs: (
            events.append(tuple(command[:2])) or subprocess.CompletedProcess(command, 0, "", "")
        ),
    )
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: None)
    return built, events


def test_server_start_starts_the_gate_before_the_engine(monkeypatch, tmp_path):
    from dreamference.advisor import serve_only

    # Exercise the Windows service probe without changing the platform of the test process.
    monkeypatch.setattr(serve_only, "sys", SimpleNamespace(platform="win32"))
    monkeypatch.setenv("SYSTEMROOT", str(tmp_path))
    mgr = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert [kwargs["gate"] for kwargs in built] == [True]
    assert events.index(("gate", 8000)) < events.index(("docker", "run"))
    assert events.index(("docker", "rm")) < events.index(("gate", 8000)), (
        "the old engine lets go of the port first"
    )


def test_a_gate_that_cannot_start_leaves_the_engine_on_the_public_port(monkeypatch):
    mgr = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, mgr, gate_starts=False)
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert [kwargs["gate"] for kwargs in built] == [True, False]
    assert ("remove gate", 8000) in events


@pytest.mark.parametrize("failure", ["docker refuses it", "it never answers"])
@pytest.mark.parametrize("config", ["on", "turned on meanwhile", "damaged meanwhile"])
def test_a_gate_that_cannot_start_ends_the_start_while_sign_in_is_enforced(
    monkeypatch, capsys, failure, config
):
    """ragon-tracker#2277: the engine took the public port, where nothing checks a credential."""
    path = Path.home() / ".config" / "dreamference" / "config.toml"
    path.parent.mkdir(parents=True, exist_ok=True)
    enforced = "[node]\nauth_enforce = true\n"
    path.write_text(enforced if config == "on" else "", encoding="utf-8")
    start, remove = ModelGate.__dict__["start"], ModelGate.__dict__["remove"]
    mgr = VLLMServerManager()
    built, _ = _quiet_start(monkeypatch, mgr, gate_starts=False)
    monkeypatch.setattr(ModelGate, "start", start)  # the real ones, on a faked Docker
    monkeypatch.setattr(ModelGate, "remove", remove)
    monkeypatch.setattr(ModelGate, "stage_tls", classmethod(lambda cls: None))
    monkeypatch.setattr(ModelGate, "app_server_launcher", classmethod(lambda cls: None))
    monkeypatch.setattr(model_gate, "START_WAIT_S", 0.05)
    monkeypatch.setattr(ModelGate, "sleep", staticmethod(lambda seconds: time.sleep(0.01)))
    there, ran = set(), []

    def docker(command, **_):
        code = 0
        if command[:2] == ["docker", "run"]:
            name = command[command.index("--name") + 1] if "--name" in command else "engine"
            ran.append(name)
            there.add(name)  # Docker keeps a container it could not start.
            code = 125 if failure == "docker refuses it" else 0
            if config != "on":
                path.write_text(enforced if config.startswith("turned") else "[node\n")
        elif command[:3] == ["docker", "rm", "-f"]:
            there.discard(command[3])
        return subprocess.CompletedProcess(command, code, "", "port is held")

    monkeypatch.setattr("subprocess.run", docker)
    with pytest.raises(SystemExit) as ended:
        mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert [kwargs["gate"] for kwargs in built] == [True], "a command for the public port was built"
    assert ran == ["dreamference-gate-8000"] and there == set()
    said = str(ended.value)
    assert "Nothing was started" in said or "engine was not started" in said
    assert "auth_enforce" in said
    assert "port is held" in capsys.readouterr().out


@pytest.mark.parametrize("enforced", [True, False])
@pytest.mark.parametrize("listing", ["lists it", "fails"])
def test_an_old_engine_that_cannot_be_removed_ends_the_start(monkeypatch, enforced, listing):
    """ragon-tracker#2338: the old engine kept the public port, and the start called it protected."""
    path = Path.home() / ".config" / "dreamference" / "config.toml"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("[node]\nauth_enforce = true\n" if enforced else "", encoding="utf-8")
    mgr = VLLMServerManager()
    _, events = _quiet_start(monkeypatch, mgr, gate_starts=True)

    def docker(command, **_):
        events.append(tuple(command[:2]))
        if command[:3] == ["docker", "rm", "-f"]:
            return subprocess.CompletedProcess(command, 1, "", "permission denied")
        if command[:2] == ["docker", "ps"]:
            if listing == "fails":
                return subprocess.CompletedProcess(command, 1, "", "cannot connect")
            return subprocess.CompletedProcess(command, 0, "0123456789ab\n", "")
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr("subprocess.run", docker)
    with pytest.raises(SystemExit) as ended:
        mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert ("gate", 8000) not in events and ("docker", "run") not in events
    said = str(ended.value)
    assert "dreamference-vllm-8000" in said and "permission denied" in said
    assert ("without a sign-in" in said) is enforced


def test_a_refused_removal_of_no_container_does_not_end_the_start(monkeypatch):
    """Older Docker releases report an error for `rm -f` of a container that does not exist."""
    mgr = VLLMServerManager()
    _, events = _quiet_start(monkeypatch, mgr, gate_starts=True)

    def docker(command, **_):
        events.append(tuple(command[:2]))
        code = 1 if command[:3] == ["docker", "rm", "-f"] else 0
        return subprocess.CompletedProcess(command, code, "", "No such container")

    monkeypatch.setattr("subprocess.run", docker)
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert events.index(("gate", 8000)) < events.index(("docker", "run"))


def test_server_start_prepares_the_recipes_runtime_patch_before_the_engine(monkeypatch):
    mgr = VLLMServerManager()
    _, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    # SGLang's recipe carries runtime patches; ragon-serve, the default since 0.9.0, carries none.
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False, engine="sglang")
    image = get_model_launch_overrides("qwen3.8-27b-nvfp4-dflash2", "sglang")["docker_image"]
    # Two files of the image are patched: its Responses endpoint and its model list.
    assert ("patch", image, 2) in events
    assert events.index(("patch", image, 2)) < events.index(("docker", "run"))


def test_a_runtime_patch_that_cannot_be_prepared_stops_the_start(monkeypatch):
    # Serving the image unpatched would bring back the split history (models-and-engines.md).
    mgr = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    monkeypatch.setattr(
        "dreamference.vllm_server.sglang_runtime_patcher.SGLangRuntimePatcher.prepare",
        classmethod(lambda cls, image, patches: "1 anchor(s) of the patch to x.py no longer match"),
    )
    with pytest.raises(SystemExit) as stopped:
        mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False, engine="sglang")
    assert built == [] and ("docker", "run") not in events
    assert "❌ The recipe's SGLang runtime patch could not be prepared" in str(stopped.value.code)
    assert "no longer match" in str(stopped.value.code)


def test_a_chat_template_that_cannot_be_prepared_stops_the_start(monkeypatch, capsys):
    # A patch anchor the checkpoint's template lacks would serve the refusals the patches remove
    # (specs/DREAMFERENCE_ARCHITECTURE.md §3.3).
    mgr = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    monkeypatch.setattr(
        "dreamference.vllm_server.chat_template_patcher.ChatTemplatePatcher.prepare",
        classmethod(lambda cls, *a: None),
    )
    with pytest.raises(SystemExit) as stopped:
        mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False, engine="sglang")
    assert stopped.value.code == 1
    assert built == [] and ("docker", "run") not in events
    assert "❌ The recipe's chat template could not be prepared" in capsys.readouterr().out


def test_host_safety_is_checked_before_the_engine_starts(monkeypatch):
    # The first of the two host-safety layers runs before the load (§3.3).
    mgr = VLLMServerManager()
    _, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    monkeypatch.setattr(mgr, "check_host_safety", lambda: events.append(("host safety",)))
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)
    assert events.index(("host safety",)) < events.index(("docker", "run"))


@pytest.mark.parametrize(
    ("gate", "api_key", "gated"), [(True, None, True), (True, "k", False), (False, None, False)]
)
def test_adapters_are_prepared_only_behind_the_gate_with_no_key_of_the_callers(
    monkeypatch, gate, api_key, gated
):
    mgr = VLLMServerManager()
    _quiet_start(monkeypatch, mgr, gate_starts=True)
    asked = []
    monkeypatch.setattr(
        "dreamference.vllm_server.adapter_serving.AdapterServing.prepare",
        classmethod(lambda cls, model, image, gated, engine, *, port: asked.append(gated) or True),
    )
    mgr.start_server(
        model="qwen3.8-27b-nvfp4-dflash2", background=False, gate=gate, api_key=api_key
    )
    assert asked == [gated]


def test_no_gate_removes_one_an_earlier_start_left(monkeypatch):
    mgr = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False, gate=False)
    assert [kwargs["gate"] for kwargs in built] == [False]
    assert ("gate", 8000) not in events and ("remove gate", 8000) in events


# -- `ragon-admin night pause|resume` --------------------------------------------------------------


def test_night_pause_and_resume_from_the_command_line(capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    with pytest.raises(SystemExit) as paused:
        DreamferenceCLIController.run_cli(["night", "pause", "--for", "90m"])
    assert paused.value.code == 0
    until = ModelGate.paused_until()
    assert until is not None and 89 * 60 < until - time.time() <= 90 * 60
    assert "lets every request through until" in capsys.readouterr().out
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["night", "pause"])
    assert 59 * 60 < ModelGate.paused_until() - time.time() <= 60 * 60  # default 1 h, from now
    with pytest.raises(SystemExit) as resumed:
        DreamferenceCLIController.run_cli(["night", "resume"])
    assert resumed.value.code == 0 and ModelGate.paused_until() is None
    assert "Pause ended" in capsys.readouterr().out
    with pytest.raises(SystemExit) as bad:
        DreamferenceCLIController.run_cli(["night", "pause", "--for", "soon"])
    assert bad.value.code == 2


def test_ragon_serve_starts_behind_the_gate_without_sglangs_runtime_patch(monkeypatch):
    mgr = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False, engine="ragon")
    assert not any(event[0] == "patch" for event in events)
    assert [kwargs["gate"] for kwargs in built] == [True]
    assert events.index(("gate", 8000)) < events.index(("docker", "run"))


# -- the auth routes go to the accounts service (specs/DREAMFERENCE_AUTH.md §5.1) ----------------


@pytest.fixture
def accounts_live(tmp_path):
    """The accounts service and a gate in front of it and the stand-in engine, on scratch ports."""
    from dreamference.accounts import AccountsService, AccountsStore

    StandIn.seen = []
    StandIn.second_chunk = threading.Event()
    upstream = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    store = AccountsStore(
        tmp_path / "accounts" / "accounts.db", primary_name="box", audit_sink=[].append
    )
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    state_dir = tmp_path / "gate"
    state_dir.mkdir()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", upstream.server_address[1]),
        str(state_dir),
        accounts=("127.0.0.1", accounts.server_address[1]),
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    yield {"port": port, "state": state_dir}
    stop_gate(loop, thread, service)
    for server in (accounts, upstream):
        server.shutdown()
        server.server_close()


def test_the_gate_forwards_the_auth_routes_to_the_accounts_service_even_while_a_run_holds_it(
    accounts_live,
):
    write(accounts_live["state"], RUN_FILE, run_record())
    port = accounts_live["port"]
    body = json.dumps({"username": "t-alice", "password": "pw-alice-1", "client_id": "c"}).encode()
    with post(port, "/ragon/v1/users", body) as response:
        tokens = json.loads(response.read())
    assert set(tokens) == {"id_token", "access_token", "refresh_token", "expires_in", "token_type"}
    refresh = json.dumps(
        {"client_id": "c", "grant_type": "refresh_token", "refresh_token": tokens["refresh_token"]}
    ).encode()
    with post(port, "/oauth/token", refresh) as response:
        successor = json.loads(response.read())["refresh_token"]
        assert successor and successor != tokens["refresh_token"]
    # The caller's Authorization reaches the accounts service as it was sent.
    me = urllib.request.Request(
        f"http://127.0.0.1:{port}/ragon/v1/users/me",
        headers={"Authorization": f"Bearer {tokens['access_token']}"},
    )
    with urllib.request.urlopen(me, timeout=10) as response:
        assert json.loads(response.read())["username"] == "t-alice"
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/.well-known/jwks.json", timeout=10) as r:
        assert json.loads(r.read())["keys"][0]["alg"] == "RS256"
    assert StandIn.seen == []  # The engine never saw one of them.
    # A model request is still refused while the run holds the gate.
    with pytest.raises(urllib.error.HTTPError) as refused:
        post(port)
    assert refused.value.code == 503


def test_an_auth_route_with_no_accounts_service_answers_503_unreachable(tmp_path):
    loop = asyncio.new_event_loop()
    with socket.socket() as spare:
        spare.bind(("127.0.0.1", 0))
        dead = spare.getsockname()[1]
        service = ModelGateService(
            ("127.0.0.1", 0), ("127.0.0.1", dead), str(tmp_path), accounts=("127.0.0.1", dead)
        )
        port = loop.run_until_complete(service.start())
        thread = threading.Thread(target=loop.run_forever, daemon=True)
        thread.start()
        try:
            with pytest.raises(urllib.error.HTTPError) as answer:
                post(port, "/oauth/token", b'{"grant_type": "password"}')
            assert answer.value.code == 503
            assert json.loads(answer.value.read())["error"]["message"] == (
                "authentication server unreachable"
            )
        finally:
            stop_gate(loop, thread, service)


def test_only_the_auth_routes_go_to_the_accounts_service():
    from dreamference.config.ports import ACCOUNTS_PORT

    assert model_gate_service.ACCOUNTS_UPSTREAM == ("127.0.0.1", ACCOUNTS_PORT)
    for path in (
        "/oauth/token",
        "/oauth/revoke",
        "/oauth/token?x=1",
        "/.well-known/jwks.json",
        "/.well-known/openid-configuration",
        "/ragon/v1/users",
        "/ragon/v1/users/me/sessions/3",
        "/ragon/v1/bindings/redeem",
        "/ragon/v1/nodes",
        "/ragon/v1/usage/unauthenticated",
        "/ragon/v1/setup",
    ):
        assert ModelGateService.is_account_route(path), path
    for path in (
        "/v1/responses",
        "/v1/models",
        "/ragon/v1/usersX",
        "/oauth",
        "/ragon-gate",
        "/internal/admin/identity",
        "/internal/admin/keys",
    ):
        assert not ModelGateService.is_account_route(path), path


DEVICE_CODE = "/api/accounts/deviceauth/usercode"
DEVICE_POLL = "/api/accounts/deviceauth/token"


def test_only_the_device_sign_ins_own_requests_are_account_routes(tmp_path):
    service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 0), str(tmp_path))
    for method, path in (
        ("POST", DEVICE_CODE),
        ("POST", DEVICE_POLL),
        ("POST", DEVICE_POLL + "?x=1"),
        ("GET", "/codex/device"),
    ):
        assert service.is_device_route(method, path), (method, path)
    for method, path in (
        ("GET", DEVICE_CODE),
        ("DELETE", DEVICE_POLL),
        ("POST", "/codex/device"),
        ("POST", "/api/accounts/deviceauth"),
        ("POST", "/api/accounts/deviceauth/approve"),
        ("POST", DEVICE_CODE + "/x"),
        ("POST", "/api/accounts/other"),
        ("POST", "/oauth/device/code"),
        ("POST", "/oauth/device/approve"),
    ):
        assert not service.is_device_route(method, path), (method, path)
        assert not ModelGateService.is_account_route(path), path


def test_a_device_sign_in_goes_through_the_gate_and_its_neighbours_do_not(accounts_live):
    port = accounts_live["port"]
    with post(port, DEVICE_CODE, b'{"client_id": "ragon"}') as response:
        started = json.loads(response.read())
    assert set(started) == {"device_auth_id", "user_code", "interval"}
    poll = {name: started[name] for name in ("device_auth_id", "user_code")}
    with pytest.raises(urllib.error.HTTPError) as pending:
        post(port, DEVICE_POLL, json.dumps(poll).encode())
    assert pending.value.code == 403, "pending, in the accounts service's own words"
    # The page Codex names sends the browser to the primary's own web page.
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    connection.request("GET", "/codex/device")
    page = connection.getresponse()
    assert (page.status, page.getheader("Location")) == (302, "https://box.local:3100/device")
    connection.close()
    assert StandIn.seen == [], "the engine saw none of them"
    # A neighbour is no sign-in route: the gate serves no such path.
    with pytest.raises(urllib.error.HTTPError) as unknown:
        post(port, "/api/accounts/deviceauth/approve", b"{}")
    assert unknown.value.code == 404
    assert StandIn.seen == []


def test_a_secondarys_gate_offers_no_device_sign_in(accounts_live):
    """The exchange is bound to the primary's issuer: a secondary serves none of these."""
    write(accounts_live["state"], "node.json", {"node_id": "id-2", "secondary": True})
    port = accounts_live["port"]
    for path in (DEVICE_CODE, DEVICE_POLL):
        with pytest.raises(urllib.error.HTTPError) as unknown:
            post(port, path, b'{"client_id": "ragon"}')
        assert unknown.value.code == 404, path
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    connection.request("GET", "/codex/device")
    page = connection.getresponse()
    assert (page.status, page.getheader("Location")) == (404, None)
    connection.close()
    assert StandIn.seen == []


# -- the first account is made on the node itself (specs/DREAMFERENCE_AUTH.md §8.6) ------------


def test_the_gate_marks_a_loopback_caller_and_drops_a_forged_mark():
    head = (
        b"POST /ragon/v1/users HTTP/1.1\r\nHost: box\r\nX-Ragon-Local: 1\r\n"
        b"x-ragon-local:yes\r\nContent-Length: 2\r\n\r\n"
    )
    remote = ModelGateService.mark_local(head, False)
    assert b"ragon-local" not in remote.lower()
    assert remote.endswith(b"Content-Length: 2\r\n\r\n")
    local = ModelGateService.mark_local(head, True)
    assert local.lower().count(b"x-ragon-local") == 1
    # The gate's own mark comes first: nothing a client sends can hide it.
    assert local.startswith(b"POST /ragon/v1/users HTTP/1.1\r\nX-Ragon-Local: 1\r\nHost: box\r\n")
    assert local.endswith(b"Content-Length: 2\r\n\r\n")
    for peer in ("127.0.0.1", "::1", "::ffff:127.0.0.1", "127.0.0.2"):
        assert ModelGateService.is_loopback(peer), peer
    for peer in ("192.168.1.20", "10.0.0.3", "fe80::1%eth0", "", "not-an-address"):
        assert not ModelGateService.is_loopback(peer), peer


def accounts_service_headers(head: bytes) -> dict[str, str]:
    """The headers as the accounts service (http.server) reads them from what the gate sends."""
    body = head.split(b"\r\n", 1)[1]
    return {
        name.lower(): value for name, value in http.client.parse_headers(io.BytesIO(body)).items()
    }


@pytest.mark.parametrize("brk", [b"\n", b"\r"])
def test_a_remote_client_cannot_smuggle_the_local_mark_past_the_gate(brk):
    head = (
        b"POST /ragon/v1/users HTTP/1.1\r\nHost: box" + brk + b"X-Ragon-Local: 1\r\n"
        b"Accept: */*" + brk + b"x-ragon-local:1\r\nContent-Length: 2\r\n\r\n"
    )
    remote = ModelGateService.mark_local(head, False)
    assert b"ragon-local" not in remote.lower()
    assert "x-ragon-local" not in accounts_service_headers(remote)
    assert accounts_service_headers(remote)["content-length"] == "2"


def test_a_client_cannot_hide_the_gates_mark_behind_a_line_that_is_no_header():
    head = (
        b"POST /ragon/v1/users HTTP/1.1\r\nHost: box\r\n not-a-fold\r\njunk\r\n"
        b"X-Ragon-Local: 1\r\nContent-Length: 2\r\n\r\n"
    )
    local = ModelGateService.mark_local(head, True)
    assert accounts_service_headers(local)["x-ragon-local"] == "1"
    assert local.lower().count(b"x-ragon-local") == 1
    remote = ModelGateService.mark_local(head, False)
    assert "x-ragon-local" not in accounts_service_headers(remote)
    assert b"junk" not in remote and b"not-a-fold" not in remote


class SocketAt:
    """A writer whose socket reached `own`."""

    def __init__(self, own):
        self.own = own

    def get_extra_info(self, name):
        return (self.own, 8443) if name == "sockname" and self.own else None


def test_a_caller_from_the_nodes_own_address_is_on_the_node():
    assert ModelGateService.on_this_machine(SocketAt("192.168.1.20"), "192.168.1.20")
    assert ModelGateService.on_this_machine(SocketAt("192.168.1.20"), "127.0.0.1")
    assert not ModelGateService.on_this_machine(SocketAt("192.168.1.20"), "192.168.1.21")
    assert not ModelGateService.on_this_machine(SocketAt(None), "192.168.1.21")
    assert not ModelGateService.on_this_machine(SocketAt(""), "")


def test_a_browser_that_ragon_web_relays_is_on_the_node_only_when_it_is():
    def head(*extra):
        return b"\r\n".join([b"POST /oauth/token HTTP/1.1", b"Host: box", *extra, b"", b""])

    assert ModelGateService.relayed_local(head())
    assert ModelGateService.relayed_local(head(b"X-Ragon-Peer: 127.0.0.1"))
    assert ModelGateService.relayed_local(head(b"x-ragon-peer:::1"))
    for named in (b"X-Ragon-Peer: 192.168.1.30", b"x-ragon-peer: unknown", b"X-RAGON-PEER :"):
        assert not ModelGateService.relayed_local(head(named)), named
    assert not ModelGateService.relayed_local(
        head(b"X-Ragon-Peer: 127.0.0.1", b"X-Ragon-Peer: 192.168.1.30")
    )


def test_through_the_gate_the_setup_route_sees_a_caller_on_the_node(accounts_live):
    url = f"http://127.0.0.1:{accounts_live['port']}/ragon/v1/setup"
    with urllib.request.urlopen(url, timeout=10) as response:
        assert json.loads(response.read()) == {
            "setup": True,
            "local": True,
            "node": "box",
            "company": False,
            "accounts": True,
            "password_login": True,
            "create_account": True,
        }


def accounts_unit(monkeypatch, tmp_path, codes=None):
    """`AccountsService` with its unit folder in tmp_path and systemctl recorded."""
    from dreamference.accounts import accounts_service
    from dreamference.accounts.accounts_service import AccountsService

    calls = []
    codes = codes or {}
    monkeypatch.setattr(AccountsService, "unit_dir", classmethod(lambda cls: tmp_path / "units"))
    monkeypatch.setattr(
        AccountsService,
        "systemctl",
        classmethod(lambda cls, *args: calls.append(args) or codes.get(args[0], 0)),
    )
    monkeypatch.setattr(accounts_service.shutil, "which", lambda name: f"/usr/bin/{name}")
    return AccountsService, calls


def test_server_start_installs_the_accounts_unit_and_restarts_it_every_time(monkeypatch, tmp_path):
    service, calls = accounts_unit(monkeypatch, tmp_path)
    assert service.ensure_running()
    unit = tmp_path / "units" / "ragon-accounts.service"
    text = unit.read_text(encoding="utf-8")
    assert f"ExecStart={sys.executable} -m dreamference.accounts.accounts_service\n" in text
    assert "--secondary" not in text
    assert calls == [
        ("daemon-reload",),
        ("enable", "ragon-accounts.service"),
        ("restart", "ragon-accounts.service"),
    ]
    calls.clear()
    # Unchanged unit, restarted all the same: after `ragon update` the package under it is new.
    assert service.ensure_running()
    assert calls == [("enable", "ragon-accounts.service"), ("restart", "ragon-accounts.service")]


def test_a_secondary_runs_the_accounts_unit_as_a_secondary(monkeypatch, tmp_path):
    from dreamference.node.node_settings import NodeSettings

    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda cls: "node-p"))
    service, _ = accounts_unit(monkeypatch, tmp_path)
    assert service.ensure_running()
    text = (tmp_path / "units" / "ragon-accounts.service").read_text(encoding="utf-8")
    assert "-m dreamference.accounts.accounts_service --secondary\n" in text


def test_an_accounts_unit_systemd_refuses_is_named_not_fatal(monkeypatch, tmp_path, capsys):
    service, _ = accounts_unit(monkeypatch, tmp_path, codes={"enable": 1})
    assert not service.ensure_running()
    assert "systemctl --user status ragon-accounts.service" in capsys.readouterr().out


def test_without_systemd_the_accounts_service_command_is_named(monkeypatch, tmp_path, capsys):
    from dreamference.accounts import accounts_service

    service, calls = accounts_unit(monkeypatch, tmp_path)
    monkeypatch.setattr(accounts_service.shutil, "which", lambda name: None)
    assert not service.ensure_running()
    assert calls == []
    assert "python -m dreamference.accounts.accounts_service" in capsys.readouterr().out


@pytest.mark.parametrize(("enabled", "units"), [("1", 1), ("0", 0)])
def test_a_started_gate_keeps_the_accounts_service_running_when_accounts_are_on(
    monkeypatch, tmp_path, enabled, units
):
    from dreamference.accounts.accounts_service import AccountsService

    monkeypatch.setenv("DREAMFERENCE_ACCOUNTS_ENABLED", enabled)
    monkeypatch.setattr(
        subprocess, "run", lambda command, **kwargs: subprocess.CompletedProcess(command, 0, "", "")
    )
    monkeypatch.setattr(
        ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: {"gate": "ragon"})
    )
    started = []
    monkeypatch.setattr(
        AccountsService, "ensure_running", classmethod(lambda cls: started.append(1) or True)
    )
    assert ModelGate.start(8000, "image")
    assert len(started) == units


def test_a_gate_that_never_answers_starts_no_accounts_service(monkeypatch):
    from dreamference.accounts.accounts_service import AccountsService

    monkeypatch.setenv("DREAMFERENCE_ACCOUNTS_ENABLED", "1")
    monkeypatch.setattr(
        subprocess, "run", lambda command, **kwargs: subprocess.CompletedProcess(command, 0, "", "")
    )
    monkeypatch.setattr(model_gate, "START_WAIT_S", 0.05)
    monkeypatch.setattr(ModelGate, "sleep", staticmethod(lambda seconds: time.sleep(0.01)))
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: None))
    started = []
    monkeypatch.setattr(
        AccountsService, "ensure_running", classmethod(lambda cls: started.append(1) or True)
    )
    assert not ModelGate.start(8000, "image")
    assert started == []


def test_vllm_server_manager_start_server_hands_the_guard_to_the_psi_unit(monkeypatch):
    """Once the psi guard unit is up, the in-process watchdog stands down for it."""
    from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

    mgr = VLLMServerManager()
    _quiet_start(monkeypatch, mgr, gate_starts=True)
    watchdogs = []

    class _Watchdog:
        def __init__(self, container_name, on_trip):
            self.container_name = container_name
            self.stopped = 0
            watchdogs.append(self)

        def start(self):
            return True

        def stop(self):
            self.stopped += 1

    monkeypatch.setattr("dreamference.vllm_server.psi_watchdog.MemoryPressureWatchdog", _Watchdog)
    monkeypatch.setattr(PsiGuardUnit, "start", classmethod(lambda cls, name: True))
    # Read the flag when the finally block stops the unit, before it is reset.
    running_at_stop = []
    monkeypatch.setattr(
        PsiGuardUnit, "stop", classmethod(lambda cls: running_at_stop.append(mgr.psi_guard_running))
    )

    mgr.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False)

    assert [w.container_name for w in watchdogs] == ["dreamference-vllm-8000"]
    assert watchdogs[0].stopped == 1, "stopped once at the hand-off, not again in finally"
    assert mgr.watchdog is None
    assert running_at_stop == [True]
    assert mgr.psi_guard_running is False


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="executes /ragon/v1/install.sh updater route through POSIX /bin/sh -s",
)
def test_the_install_script_runs_ragon_update_and_nothing_else(live, tmp_path):
    # Spec A9 (owner Q3): patch 0045 points the managed daemon's updater at this route, which it
    # pipes to `/bin/sh -s`; the script updates through `ragon update` only.
    url = f"http://127.0.0.1:{live['port']}/ragon/v1/install.sh"
    with urllib.request.urlopen(url, timeout=10) as response:
        assert response.status == 200
        assert response.headers["Content-Type"].startswith("text/x-shellscript")
        script = response.read()
    assert script == model_gate_service.INSTALL_SCRIPT
    assert b"chatgpt" not in script and b"openai" not in script and b"curl" not in script
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake = bin_dir / "ragon"
    fake.write_text('#!/bin/sh\nprintf "%s|" "$@" > "$HOME/ran"\n', encoding="utf-8")
    fake.chmod(0o755)
    env = {"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(tmp_path)}
    done = subprocess.run(["/bin/sh", "-s"], input=script, env=env, timeout=10, check=False)
    assert done.returncode == 0
    assert (tmp_path / "ran").read_text(encoding="utf-8") == "update|"
    head = urllib.request.Request(url, method="HEAD")
    with urllib.request.urlopen(head, timeout=10) as response:
        assert response.status == 200 and response.read() == b""
    assert StandIn.seen == []


@pytest.mark.parametrize(
    "path",
    [
        "/backend-api/wham/tasks/list?limit=20",
        "/backend-api/wham/tasks/task_1",
        "/backend-api/wham/environments",
        "/backend-api/wham/environments/by-repo/github/acme/repo",
    ],
)
def test_cloud_task_routes_get_the_404_shape_and_the_token_stays_here(live, path):
    # Spec A8: the launcher sets CODEX_CLOUD_TASKS_BASE_URL to `<gate>/backend-api`; the gate has no
    # task service, so it answers like a Codex backend without one, and forwards nothing.
    request = urllib.request.Request(
        f"http://127.0.0.1:{live['port']}{path}",
        headers={"Authorization": "Bearer token-secret"},
    )
    with pytest.raises(urllib.error.HTTPError) as caught:
        urllib.request.urlopen(request, timeout=10)
    assert caught.value.code == 404
    raw = caught.value.read()
    error = json.loads(raw)["error"]
    assert error["code"] == "not_found"
    assert error["message"] == f"Not found: {path.split('?', 1)[0]}"
    assert b"token-secret" not in raw
    assert StandIn.seen == []


def test_placed_gate_refuses_install_until_accounts_enable_updates(live):
    (live["state"] / "placement.json").write_text(
        '{"role":"primary","node_id":"P"}', encoding="utf-8"
    )
    url = f"http://127.0.0.1:{live['port']}/ragon/v1/install.sh"
    with pytest.raises(urllib.error.HTTPError) as refused:
        urllib.request.urlopen(url, timeout=5)
    assert refused.value.code == 403
    assert b"exec " not in refused.value.read()


def test_account_proxy_replaces_site_peer_from_client():
    marked = model_gate_service.ModelGateService.mark_local(
        b"POST /ragon/v1/nodes HTTP/1.1\r\nX-Ragon-Site-Peer: forged\r\n\r\n", False, "actual"
    )
    assert b"forged" not in marked
    assert marked.count(b"X-Ragon-Site-Peer: actual") == 1


@pytest.mark.parametrize(
    "role,enabled,expected",
    [("primary", True, 200), ("primary", "true", 403), ("secondary", True, 403)],
)
def test_install_reply_obeys_primary_boolean_switch(live, monkeypatch, role, enabled, expected):
    record = {"role": role, "node_id": "P"}
    if role == "secondary":
        record.update(
            key="ab" * 24, primary={"node_id": "other", "host": "peer", "port": 1, "ca_file": "ca"}
        )
    (live["state"] / "placement.json").write_text(json.dumps(record), encoding="utf-8")

    async def lookup(self, path, bearer=None):
        assert path == "/ragon/v1/update-policy"
        return 200, {"enabled": enabled}

    monkeypatch.setattr(model_gate_service.GateAuth, "fetch", lookup)
    url = f"http://127.0.0.1:{live['port']}/ragon/v1/install.sh"
    if expected == 200:
        with urllib.request.urlopen(url, timeout=5) as response:
            assert response.read() == model_gate_service.INSTALL_SCRIPT
    else:
        with pytest.raises(urllib.error.HTTPError) as refused:
            urllib.request.urlopen(url, timeout=5)
        assert refused.value.code == 403


@pytest.mark.parametrize(
    "switch,updates,expected",
    [
        pytest.param({"remote_sessions": True}, True, 200, id="allowed"),
        pytest.param({"remote_sessions": True}, False, 403, id="updates-off"),
        pytest.param({"remote_sessions": False}, True, 403, id="switch-off"),
        pytest.param({"remote_sessions": "true"}, True, 403, id="switch-not-a-boolean"),
        pytest.param(None, True, 403, id="switch-absent"),
    ],
)
def test_the_windows_updater_script_needs_both_switches(
    live, monkeypatch, tmp_path, switch, updates, expected
):
    state = live["state"]
    write(state, "placement.json", {"role": "primary", "node_id": "P"})
    if switch is not None:
        write(state, FEATURE_FILE, switch)

    async def lookup(self, path, bearer=None):
        assert path == "/ragon/v1/update-policy"
        return 200, {"enabled": updates}

    monkeypatch.setattr(model_gate_service.GateAuth, "fetch", lookup)
    url = f"http://127.0.0.1:{live['port']}/ragon/v1/install.ps1"
    if expected == 403:
        with pytest.raises(urllib.error.HTTPError) as refused:
            urllib.request.urlopen(url, timeout=5)
        assert refused.value.code == 403
        assert refused.value.read() == b""
    else:
        with urllib.request.urlopen(url, timeout=5) as response:
            assert response.headers["Content-Type"] == "text/plain; charset=utf-8"
            script = response.read()
        assert script == model_gate_service.POWERSHELL_INSTALL_SCRIPT
        # The Windows updater looks for these words before it runs a script.
        assert b"CODEX_INSTALL_IF_LATEST" in script and b"CODEX_INSTALL_DAEMON_ONLY" in script
        if sys.platform == "win32":
            run_daemon_powershell_update(script, tmp_path)
    assert StandIn.seen == []


def run_daemon_powershell_update(script, tmp_path):
    """Run the fetched script as the daemon does, with a scratch launcher and no release access."""
    marker = tmp_path / "ran"
    launcher = tmp_path / "ragon.cmd"
    launcher.write_text(
        '@echo off\n> "%RAGON_TEST_MARKER%" echo %*\nexit /b 0\n',
        encoding="ascii",
    )
    powershell = Path(os.environ["SYSTEMROOT"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    env = {
        **os.environ,
        "PATH": str(tmp_path),
        "PATHEXT": ".CMD",
        "CODEX_HOME": str(tmp_path / "home"),
        "CODEX_INSTALL_IF_LATEST": "1",
        "CODEX_INSTALL_DAEMON_ONLY": "1",
        "RAGON_TEST_MARKER": str(marker),
    }
    result = subprocess.run(
        [
            str(powershell),
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "try { Invoke-Expression ([Console]::In.ReadToEnd()) } catch { Write-Error $_; exit 1 }",
        ],
        input=script,
        env=env,
        cwd=tmp_path,
        capture_output=True,
        timeout=10,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert marker.read_text(encoding="ascii").strip() == "update"


def test_primary_serves_only_staged_desktop_distribution_assets(live, monkeypatch, tmp_path):
    distribution = tmp_path / "distribution"
    distribution.mkdir()
    asset = "Ragon-0.9.12-arm64.dmg"
    payload = b"test installer" * 8192
    (distribution / asset).write_bytes(payload)
    (distribution / "private.txt").write_text("outside the distribution contract", encoding="utf-8")
    (distribution / "Ragon-0.9.12-x64.dmg").symlink_to(distribution / "private.txt")
    base = f"http://127.0.0.1:{live['port']}/ragon/v1/desktop"
    monkeypatch.delenv("RAGON_DESKTOP_DISTRIBUTION", raising=False)
    with pytest.raises(urllib.error.HTTPError) as disabled:
        urllib.request.urlopen(f"{base}/{asset}", timeout=5)
    assert disabled.value.code == 404

    monkeypatch.setenv("RAGON_DESKTOP_DISTRIBUTION", str(distribution))
    placement = live["state"] / "placement.json"
    placement.write_text("{", encoding="utf-8")
    with pytest.raises(urllib.error.HTTPError) as malformed:
        urllib.request.urlopen(f"{base}/{asset}", timeout=5)
    assert malformed.value.code == 404

    placement.write_text('{"role":"primary","node_id":"P"}', encoding="utf-8")
    with urllib.request.urlopen(f"{base}/{asset}", timeout=5) as response:
        assert response.read() == payload
    request = urllib.request.Request(f"{base}/{asset}", method="HEAD")
    with urllib.request.urlopen(request, timeout=5) as response:
        assert response.headers["Content-Length"] == str(len(payload))
        assert response.read() == b""

    for filename in ["private.txt", "../distribution/private.txt", "Ragon-0.9.12-x64.dmg"]:
        with pytest.raises(urllib.error.HTTPError) as refused:
            urllib.request.urlopen(f"{base}/{filename}", timeout=5)
        assert refused.value.code == 404
    placement.write_text(
        json.dumps(
            {
                "role": "secondary",
                "node_id": "P",
                "key": "ab" * 24,
                "primary": {"node_id": "other", "host": "peer", "port": 1, "ca_file": "ca"},
            }
        ),
        encoding="utf-8",
    )
    with pytest.raises(urllib.error.HTTPError) as secondary:
        urllib.request.urlopen(f"{base}/{asset}", timeout=5)
    assert secondary.value.code == 404


# -- `ragon-admin server start --port` / `--no-gate`, down to the `docker run` line (#3035, #3059) ---


class _LoadFailed:
    """A loading monitor whose server never comes up, which ends the start after the launch."""

    server_ready = False
    fatal = "model load failed"

    def start(self):
        pass

    def stop(self):
        pass


def _cli_start(monkeypatch, *flags):
    """`server start` as typed, with docker recorded in place of run.

    Returns the engine's `docker run` command and the gate's calls.
    """
    mgr = VLLMServerManager()
    _built, events = _quiet_start(monkeypatch, mgr, gate_starts=True)
    # The command line builds its own manager, so what `_quiet_start` set on the one above is set
    # on the class; `build_launch_command` stays the real one.
    for name, value in (
        ("is_docker_available", lambda self: True),
        ("ensure_docker_image", lambda self, image: True),
        ("check_host_safety", lambda self: None),
        ("_evict_model_page_cache", lambda self, model: 0.0),
        ("_reset_stale_compile_cache", lambda self, *a, **k: None),
        ("stop_server", lambda self, port=8000: None),
        ("remove_server", lambda self, port=8000: None),
    ):
        monkeypatch.setattr(VLLMServerManager, name, value)
    monkeypatch.setattr(
        "dreamference.cli.dreamference_cli_controller.create_model_loading_monitor",
        lambda *a, **k: _LoadFailed(),
    )
    monkeypatch.setattr(
        "dreamference.vllm_server.diffusion_server_manager.DiffusionServerManager.remove_leftover",
        classmethod(lambda cls, port=8001: None),
    )
    commands = []

    def docker(command, **kwargs):
        commands.append([str(part) for part in command])
        return subprocess.CompletedProcess(command, 0, "", "")

    # The launch also follows the container's log with `Popen`, which would reach a real docker.
    def follow(command, **kwargs):
        commands.append([str(part) for part in command])
        return SimpleNamespace(stdout=io.StringIO(""), poll=lambda: 0)

    monkeypatch.setattr("subprocess.run", docker)
    monkeypatch.setattr("subprocess.Popen", follow)
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["server", "start", "--engine", "sglang", *flags])
    launches = [
        command
        for command in commands
        if command[:2] == ["docker", "run"]
        and any(p.startswith("--oom-score-adj") for p in command)
    ]
    assert len(launches) == 1, commands
    assert [c[:3] for c in commands if c[:2] == ["docker", "logs"]] == [["docker", "logs", "-f"]]
    return launches[0], [event for event in events if event[0] in ("gate", "remove gate")]


def _value_after(command, flag):
    return command[command.index(flag) + 1]


def test_server_start_port_reaches_the_container_and_its_gate(monkeypatch):
    command, gate = _cli_start(monkeypatch, "--port", "8123")
    assert _value_after(command, "--name") == "dreamference-vllm-8123", command
    # A gated engine listens on loopback, 10000 above the public port the gate holds.
    assert _value_after(command, "--port") == "18123", command
    assert ("gate", 8123) in gate


def test_server_start_no_gate_serves_the_port_from_the_engine(monkeypatch):
    gated, gate = _cli_start(monkeypatch)
    assert ("gate", 8000) in gate
    assert ENGINE_BIND_ADDRESS in " ".join(gated)
    open_port, gate = _cli_start(monkeypatch, "--no-gate")
    assert ENGINE_BIND_ADDRESS not in " ".join(open_port), open_port
    assert [name for name, _port in gate] == ["remove gate"], gate


def test_two_writers_of_the_gates_state_have_a_staging_file_each(tmp_path, monkeypatch):
    """ragon-tracker#4129: the second writes from start to end while the first is half done."""
    path, inside = tmp_path / "record.json", []
    real = Path.replace

    def replace(staging, target):
        if not inside:
            inside.append(staging)
            ModelGate._write(path, {"writer": 2})
        return real(staging, target)

    monkeypatch.setattr(Path, "replace", replace)
    ModelGate._write(path, {"writer": 1})
    assert json.loads(path.read_text()) == {"writer": 1}
    assert list(tmp_path.iterdir()) == [path]
