"""scripts/signal_latency_probe.py: its pure parts, and a run against a stub server on loopback."""

import importlib.util
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import ClassVar

import pytest

SPEC = importlib.util.spec_from_file_location(
    "signal_latency_probe",
    Path(__file__).resolve().parents[1] / "scripts" / "signal_latency_probe.py",
)
probe = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = probe
SPEC.loader.exec_module(probe)


def sample(variant, call, ttft, total=None, question=0):
    return probe.Sample(variant, question, call, ttft, ttft + 1 if total is None else total)


def test_percentile_is_nearest_rank_and_safe_when_empty():
    assert probe.percentile([], 95) == 0.0
    assert probe.percentile([3, 1, 2], 50) == 2
    assert probe.percentile(list(range(1, 101)), 95) == 95
    assert probe.percentile([7], 95) == 7


def test_summary_splits_first_calls_from_follow_ups_per_variant():
    rows = [
        sample("with", 0, 10),
        sample("with", 1, 1),
        sample("with", 2, 2),
        sample("without", 1, 20),
    ]
    summary = probe.summarize(rows)
    assert summary["with"]["first ttft"]["n"] == 1
    assert summary["with"]["follow-up ttft"]["p95"] == 2
    assert summary["without"]["follow-up ttft"]["p50"] == 20
    assert "with" in probe.render(summary)


def test_budgets_apply_to_the_keyed_run_only():
    bad_follow = probe.summarize([sample("with", 1, probe.FOLLOW_UP_TTFT_BUDGET_S + 0.1)])
    assert "follow-up" in probe.check_budgets(bad_follow)[0]
    bad_first = probe.summarize([sample("with", 0, probe.FIRST_QUESTION_TTFT_BUDGET_S + 1)])
    assert "first-question" in probe.check_budgets(bad_first)[0]
    assert (
        probe.check_budgets(probe.summarize([sample("with", 0, 29), sample("with", 1, 4.9)])) == []
    )
    # The unkeyed run is the slow baseline being compared against: it is never held to the budgets.
    assert probe.check_budgets(probe.summarize([sample("without", 1, 99)])) == []
    assert (probe.FOLLOW_UP_TTFT_BUDGET_S, probe.FIRST_QUESTION_TTFT_BUDGET_S) == (5.0, 30.0)


def test_arguments_parse_with_the_phone_like_defaults_and_refuse_bad_ones():
    args = probe.parse_args(["http://127.0.0.1:1/"])
    assert (args.url, args.workers, args.questions, args.calls, args.prompt_tokens) == (
        "http://127.0.0.1:1",
        3,
        3,
        3,
        16_000,
    )
    assert (args.tool_gap_s, args.question_gap_s, args.variants) == (1.0, 40.0, ["without", "with"])
    assert probe.parse_args(["http://h", "--variant", "with", "--workers", "0"]).variants == [
        "with"
    ]
    for bad in (["ftp://h"], ["http://h", "--calls", "0"], ["http://h", "--tool-gap", "-1"], []):
        with pytest.raises(SystemExit):
            probe.parse_args(bad)


class Stub(BaseHTTPRequestHandler):
    bodies: ClassVar[list] = []
    models: ClassVar[list[dict[str, str]]] = [{"id": "stub-model"}]

    def log_message(self, *a):
        pass

    def do_GET(self):
        if self.path != "/v1/models":
            self.send_error(404)
            return
        body = json.dumps({"data": Stub.models}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        Stub.bodies.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for word in ("one", "two"):
            self.wfile.write(
                b"data: "
                + json.dumps({"choices": [{"delta": {"content": word}}]}).encode()
                + b"\n\n"
            )
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")


@pytest.fixture
def server():
    Stub.bodies = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Stub)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{httpd.server_port}"
    httpd.shutdown()


def test_a_run_against_a_stub_server_keys_only_the_keyed_variant(server, capsys):
    argv = [
        server,
        "--workers",
        "1",
        "--questions",
        "2",
        "--calls",
        "2",
        "--prompt-tokens",
        "40",
        "--tool-gap",
        "0",
        "--question-gap",
        "0",
        "--warmup",
        "0",
    ]
    assert probe.main(argv) == 0
    out = capsys.readouterr().out
    assert "follow-up ttft" in out and "budgets kept" in out
    keyed = [b for b in Stub.bodies if "prompt_cache_key" in b]
    assert keyed and all(b["prompt_cache_key"].startswith(("phone-", "w0-")) for b in keyed)
    phone = [b for b in Stub.bodies if b.get("max_tokens") == 150]
    assert len(phone) == 2 * 2 * 2  # two variants, two questions, two calls
    assert sum("prompt_cache_key" in b for b in phone) == 4


def test_a_run_refuses_an_empty_model_list(server, monkeypatch, capsys):
    monkeypatch.setattr(Stub, "models", [])

    argv = [server, "--workers", "0", "--questions", "1", "--calls", "1", "--warmup", "0"]
    assert probe.main(argv) == 1
    assert "/v1/models lists no model" in capsys.readouterr().err
    assert Stub.bodies == []
