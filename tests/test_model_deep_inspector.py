"""`ragon-admin main-model inspect --deep` probes.

They run on stand-ins for the server's metrics and log, so no test here reaches a server or a
container.
"""

from concurrent.futures import ThreadPoolExecutor
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, HTTPServer
from types import SimpleNamespace
from unittest.mock import patch

import pytest

from dreamference.cli.model_deep_inspector import WORKLOAD_PROBES, ModelDeepInspector
from dreamference.node.service_key import KEY_PREFIX, ServiceKey


def test_a_metrics_read_that_fails_midway_keeps_the_workloads_already_measured():
    # It returned [] there, throwing away every row measured before the failed read.
    counters = {"drafts": 0.0, "drafted": 0.0, "accepted": 0.0, "per_pos": [0.0, 0.0]}
    reads = []

    def spec_counters(cls, host, session=None):
        reads.append(host)
        if len(reads) == 3:
            return None
        counters["drafts"] += 10
        counters["drafted"] += 20
        counters["accepted"] += 15
        counters["per_pos"] = [p + 8 for p in counters["per_pos"]]
        return dict(counters)

    with (
        patch.object(ModelDeepInspector, "_spec_counters", classmethod(spec_counters)),
        patch("requests.post", return_value=SimpleNamespace(status_code=HTTPStatus.OK)),
    ):
        rows = ModelDeepInspector.profile_acceptance_by_workload("h", "http://h/v1", "m")
    assert len(WORKLOAD_PROBES) >= 2
    assert rows and rows[0]["category"] == WORKLOAD_PROBES[0][0]


def test_a_server_that_captured_no_cuda_graph_is_reported_not_a_crash():
    # An eager server logs an empty capture list; max() of it raised ValueError.
    log = "'cudagraph_capture_sizes': []\n"
    with patch.object(ModelDeepInspector, "_container_log", classmethod(lambda cls, c: log)):
        rows = ModelDeepInspector.graph_coverage("vllm", "8")
    assert "CUDA graphs" in rows


def test_an_fp8_e5m2_kv_cache_is_counted_at_one_byte_a_value():
    # Only fp8 and fp8_e4m3 were in the table: the other fp8 format the engines take fell back to
    # two bytes and doubled the KV per token and the realised pool.
    config = {
        "text_config": {
            "layer_types": ["full_attention"] * 4,
            "num_key_value_heads": 2,
            "head_dim": 128,
        }
    }
    with (
        patch.object(ModelDeepInspector, "_snapshot_config", classmethod(lambda cls, m: config)),
        patch.object(ModelDeepInspector, "_container_log", classmethod(lambda cls, c: "")),
    ):
        rows = ModelDeepInspector.kv_geometry("m", "c", "fp8_e5m2")
    assert rows["KV per token"].startswith("2.0 KiB") and "x 1B x" in rows["KV per token"]


REMOTE = "remote"
REFUSED = "refused"


@pytest.mark.parametrize("case", ["loopback", REFUSED, "redirect", REMOTE])
def test_workload_probe_protects_the_service_key(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], case: str
) -> None:
    """Check real requests through a loopback service and an ambient HTTP proxy."""
    key = KEY_PREFIX + "fixture-canary"
    ServiceKey.write(key)
    posts: list[tuple[str, bool, bool]] = []
    proxy_requests: list[str] = []

    class Gate(BaseHTTPRequestHandler):
        def log_message(self, message: str, *args: object) -> None:
            pass

        def do_GET(self) -> None:
            if self.path.startswith("http:"):
                proxy_requests.append(self.path)
            self.send_response(HTTPStatus.OK)
            self.end_headers()
            count = len(posts)
            body = (
                f"vllm:spec_decode_num_drafts_total{{}} {count}\n"
                f"vllm:spec_decode_num_draft_tokens_total{{}} {count * 2}\n"
                f"vllm:spec_decode_num_accepted_tokens_total{{}} {count}\n"
            )
            self.wfile.write(body.encode())

        def do_POST(self) -> None:
            value = self.headers.get("Authorization")
            posts.append((self.path, value is not None, value == f"Bearer {key}"))
            self.rfile.read(int(self.headers["Content-Length"]))
            status = {
                "refused": HTTPStatus.UNAUTHORIZED,
                "redirect": HTTPStatus.TEMPORARY_REDIRECT,
            }.get(case, HTTPStatus.OK)
            if self.path.endswith("/redirected"):
                status = HTTPStatus.OK
            self.send_response(status)
            if status == HTTPStatus.TEMPORARY_REDIRECT:
                self.send_header("Location", "/redirected")
            self.end_headers()
            # A server can echo an Authorization value in a failed response.
            self.wfile.write((value or "").encode())

    with HTTPServer(("localhost", 0), Gate) as gate, ThreadPoolExecutor(max_workers=1) as pool:
        address = f"http://localhost:{gate.server_port}"
        monkeypatch.setenv("http_proxy", address)
        monkeypatch.setenv("no_proxy", "")
        host = "http://remote.invalid" if case == REMOTE else address
        pool.submit(gate.serve_forever, 0.01)
        try:
            rows = ModelDeepInspector.profile_acceptance_by_workload(
                host, f"{host}/v1/chat/completions", "fixture"
            )
        finally:
            gate.shutdown()

    captured = capsys.readouterr()
    output = captured.out + captured.err
    if key in output:
        pytest.fail("probe output included the fixture credential")
    path = "/v1/chat/completions"
    if case == REMOTE:
        assert proxy_requests
        assert posts == [(f"{host}{path}", False, False)] * len(WORKLOAD_PROBES)
    else:
        assert not proxy_requests
        assert posts == [(path, True, True)] * len(WORKLOAD_PROBES)
    if case in ("loopback", REMOTE):
        assert [row["category"] for row in rows] == [category for category, _ in WORKLOAD_PROBES]
    else:
        assert rows == []
        status = HTTPStatus.UNAUTHORIZED if case == REFUSED else HTTPStatus.TEMPORARY_REDIRECT
        assert f"HTTP {status.value}" in output
