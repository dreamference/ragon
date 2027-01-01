"""Exercise the local benchmark contract through a live gate and an engine fixture."""

import asyncio
import json
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest
from test_model_gate import stop_gate

from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_idle_window import NightShiftIdleWindow
from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.node.node_lanes import NodeLanes
from dreamference.node.node_pairing import NodePairing
from dreamference.vllm_server.model_gate_service import ModelGateService

COUNTERS = "/ragon/benchmark-counters"


class Engine(BaseHTTPRequestHandler):
    """An engine whose token counters change only during fixture inference."""

    def do_GET(self):
        if self.path == "/metrics":
            self.server.probes.append(time.monotonic())
            started = self.server.completed
            body = (
                f"process_start_time_seconds {self.server.generation}\n"
                "sglang:max_total_num_tokens 32768\n"
                "sglang:num_running_reqs 0\n"
                "sglang:num_queue_reqs 0\n"
                f'sglang:prompt_tokens_total{{model_name="fixture"}} {started * 2}\n'
                f'sglang:generation_tokens_total{{model_name="fixture"}} {started}\n'
            ).encode()
        elif self.path == "/v1/models":
            body = b'{"data":[{"id":"fixture","max_model_len":4096}]}'
        else:
            body = b"{}"
        self.reply(body)

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        if getattr(self.server, "fail", False):
            self.reply(b'{"error":{}}', 503)
        else:
            self.server.completed += 1
            self.reply(b'{"choices":[]}')

    def reply(self, body, status=200):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


@pytest.fixture
def node(tmp_path):
    with ThreadingHTTPServer(("127.0.0.1", 0), Engine) as engine:
        engine.completed = 0
        engine.generation = 1
        engine.probes = []
        engine_thread = threading.Thread(target=engine.serve_forever)
        engine_thread.start()
        loop = asyncio.new_event_loop()
        gate = ModelGateService(("127.0.0.1", 0), engine.server_address, str(tmp_path))
        port = loop.run_until_complete(gate.start())
        gate_thread = threading.Thread(target=loop.run_forever)
        gate_thread.start()
        try:
            yield f"http://127.0.0.1:{port}", f"http://127.0.0.1:{engine.server_port}", engine
        finally:
            stop_gate(loop, gate_thread, gate)
            engine.shutdown()
            engine_thread.join()


def read(url, body=None):
    request = urllib.request.Request(url, data=body)
    with urllib.request.urlopen(request, timeout=5) as response:
        return response.read()


def pair(tmp_path, node, arm="arm"):
    from dreamference.swe_bench.benchmark_snapshots import BenchmarkSnapshots

    service, engine, _ = node
    return BenchmarkSnapshots(tmp_path / arm, "run", arm, "build", service, engine, "sglang")


def test_fixture_inference_binds_counters_outside_timing(tmp_path, node):
    service, _, engine = node
    snapshots = pair(tmp_path, node)
    start = snapshots.capture("start")
    timed_start = time.monotonic()
    read(service + "/v1/chat/completions", b'{"model":"fixture"}')
    timed_end = time.monotonic()
    end = snapshots.capture("end")
    snapshots.validate()
    for source, field in (
        ("service", "requests_started_total"),
        ("service", "requests_succeeded_total"),
        ("engine", "prompt_tokens_total"),
        ("engine", "generation_tokens_total"),
    ):
        assert end[source][field] > start[source][field]
    assert end["service"]["requests_failed_total"] == start["service"]["requests_failed_total"]
    assert all(not timed_start <= sampled <= timed_end for sampled in engine.probes)
    manifest = json.loads((tmp_path / "arm" / "manifest.json").read_text())
    assert (manifest["run"], manifest["arm"], manifest["build"]) == ("run", "arm", "build")


@pytest.mark.parametrize(
    "filename", ["start-service.json", "end-service.json", "start-engine.json", "end-engine.json"]
)
def test_missing_snapshot_refuses_result(tmp_path, node, filename):
    snapshots = pair(tmp_path, node)
    snapshots.capture("start")
    snapshots.capture("end")
    snapshots.validate()
    (tmp_path / "arm" / filename).unlink()
    with pytest.raises(ValueError):
        snapshots.validate()


@pytest.mark.parametrize("fault", ["corrupt", "other-arm", "restart", "decrease"])
def test_invalid_snapshot_refuses_result(tmp_path, node, fault):
    snapshots = pair(tmp_path, node)
    engine = node[2]
    engine.completed = 1
    snapshots.capture("start")
    if fault == "restart":
        engine.generation += 1
    if fault == "decrease":
        engine.completed = 0
    snapshots.capture("end")
    target = tmp_path / "arm" / "end-engine.json"
    if fault == "corrupt":
        target.write_bytes(b"{")
    if fault == "other-arm":
        pair(tmp_path, node, "other").capture("end")
        target.write_bytes((tmp_path / "other" / target.name).read_bytes())
    with pytest.raises(ValueError):
        snapshots.validate()


def test_models_status_and_zero_counters_coexist_with_old_metrics(tmp_path, node):
    service, _, _ = node
    model = json.loads(read(service + "/v1/models"))
    assert any(row["id"] == "fixture" for row in model["data"])
    status = model["ragon_node_status"]
    assert status == {
        "kv_pool_tokens": 32768,
        "running_requests": 0,
        "queued_requests": 0,
        "idle_seconds": 0,
    }
    assert b"sglang:num_queue_reqs" in read(service + "/metrics")
    snapshots = pair(tmp_path, node)
    assert snapshots.capture("start")["engine"]["generation_tokens_total"] == 0
    assert snapshots.capture("end")["service"]["requests_started_total"] == 0
    snapshots.validate()


def test_peer_sizing_uses_status_and_skips_an_old_node(monkeypatch, node):
    service, legacy, _ = node
    monkeypatch.setattr(NodePairing, "resolve", lambda _row: "127.0.0.1")
    record = {"node": "peer"}
    for url, expected in ((service, 32768), (legacy, None)):
        monkeypatch.setattr(
            NodeLanes, "info", lambda _row, url=url: {"model_port": int(url.rsplit(":", 1)[1])}
        )
        lane, _ = NodeLanes._replica(
            record, ("fixture", 4096), NightShiftHost, lambda pool: (1, pool)
        )
        assert (lane["budget"] if lane else None) == expected


def test_remote_idle_accepts_seen_zero_and_holds_missing_status(node):
    service, legacy, _ = node
    for url, is_idle in ((service, True), (legacy, False)):
        waiting = {url: NightShiftIdleWindow(0)}
        result = NightShiftRunner._poll_idle(waiting, url, "local", "fixture")
        assert (result is None) is is_idle


def test_counter_route_refuses_forwarded_requests(node):
    from urllib.error import HTTPError

    service, _, _ = node
    request = urllib.request.Request(service + COUNTERS, headers={"Forwarded": "for=127.0.0.1"})
    with pytest.raises(HTTPError) as denied:
        urllib.request.urlopen(request, timeout=5)
    assert denied.value.code == 403
    assert "requests_started_total" in json.loads(read(service + COUNTERS))


def test_a_failed_engine_response_counts_once(node):
    from urllib.error import HTTPError

    service, _, engine = node
    engine.fail = True
    with pytest.raises(HTTPError) as failed:
        read(service + "/v1/chat/completions", b'{"model":"fixture"}')
    assert failed.value.code == 503
    counters = json.loads(read(service + COUNTERS))
    assert counters["requests_started_total"] == counters["requests_failed_total"] == 1
    assert counters["requests_succeeded_total"] == 0
