"""Model names sent by local clients when the endpoint has its own catalogue."""

import json
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

import pytest
import requests

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.night_shift.chooser_candidate import ChooserCandidate
from dreamference.night_shift.night_shift_chooser import NightShiftChooser
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.node_self_test import NodeSelfTest
from scripts import signal_latency_probe

ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture
def endpoint():
    """Record actual generation requests and advertise a fresh model ID for each test."""
    listed = [f"catalogue/model-{uuid4().hex}"]
    sent = []
    catalogue = {"data": [{"id": name, "object": "model"} for name in listed], "object": "list"}

    class Handler(BaseHTTPRequestHandler):
        def reply(self, body, content_type="application/json"):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/v1/models":
                self.reply(json.dumps(catalogue).encode())
            else:
                self.send_error(404)

        def do_POST(self):
            if self.path not in ("/v1/chat/completions", "/v1/responses"):
                self.send_error(404)
                return
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            sent.append(body.get("model"))
            if body.get("stream"):
                self.reply(
                    b'data: {"choices":[{"delta":{"content":"ready"}}]}\n\ndata: [DONE]\n\n',
                    "text/event-stream",
                )
            elif self.path == "/v1/responses":
                self.reply(
                    json.dumps(
                        {
                            "id": "resp_test",
                            "object": "response",
                            "model": listed[0],
                            "output": [
                                {
                                    "type": "message",
                                    "role": "assistant",
                                    "content": [
                                        {"type": "output_text", "text": "ready", "annotations": []}
                                    ],
                                }
                            ],
                        }
                    ).encode()
                )
            else:
                self.reply(b'{"choices":[{"message":{"content":"ready"},"finish_reason":"stop"}]}')

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("localhost", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server.server_address, catalogue, listed, sent
        finally:
            server.shutdown()
            thread.join()


def test_signal_probe_sends_a_listed_model(endpoint):
    (host, port), _, listed, sent = endpoint
    result = signal_latency_probe.main(
        [
            f"http://{host}:{port}",
            "--workers",
            "0",
            "--questions",
            "1",
            "--calls",
            "1",
            "--variant",
            "with",
            "--tool-gap",
            "0",
            "--prompt-tokens",
            "4",
        ]
    )
    assert result == 0
    assert sent == listed


def test_site_assistant_default_sends_a_listed_model(endpoint, monkeypatch, tmp_path):
    (host, port), _, listed, sent = endpoint
    monkeypatch.syspath_prepend(str(ROOT / "scripts" / "site_assistant"))
    import service

    def ask_once(server):
        assert server.assistant.model.complete("system", "question", 5, 2) == "ready"

    monkeypatch.setattr(service.SiteIndex, "from_repository", lambda _: service.SiteIndex([]))
    monkeypatch.setattr(service.AssistantServer, "serve_forever", ask_once)
    service.main(
        [
            "--port",
            "0",
            "--model-url",
            f"http://{host}:{port}/v1",
            "--leads-file",
            str(tmp_path / "leads"),
        ]
    )
    assert sent == listed


def test_direct_node_self_test_sends_a_listed_model(endpoint):
    (host, port), _, listed, sent = endpoint
    engine = ForwardNode("primary", host, port, None, local=True)
    assert NodeSelfTest().generation(engine, floor=None, limit=3) > 0
    assert sent == listed


def test_inspect_skips_generation_when_no_model_is_listed(endpoint):
    (host, port), catalogue, _, sent = endpoint
    catalogue["data"] = []
    url = f"http://{host}:{port}"
    with requests.Session() as session:
        model, _ = DreamferenceCLIController._inspect_resolve_model(session, url, "configured-old")
        if model:
            DreamferenceCLIController._inspect_probe_reasoning(
                session, url + "/v1/chat/completions", model, {}
            )
    assert sent == []


def test_night_shift_judge_recovers_after_an_empty_model_list(endpoint):
    (host, port), catalogue, listed, sent = endpoint
    cards = catalogue["data"]
    catalogue["data"] = []
    judge = NightShiftChooser.server_judge(f"http://{host}:{port}", "task")
    candidates = (ChooserCandidate("a", "patch A", []), ChooserCandidate("b", "patch B", []))
    judge(*candidates)
    catalogue["data"] = cards
    judge(*candidates)
    assert sent == listed


def test_accounts_sdk_example_sends_a_listed_model(endpoint, monkeypatch):
    pytest.importorskip("openai", reason="the accounts example uses the sdk test extra")
    (host, port), _, listed, sent = endpoint
    monkeypatch.setenv("OPENAI_BASE_URL", f"http://{host}:{port}/v1")
    monkeypatch.setenv("OPENAI_API_KEY", "example")
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    (example,) = [
        code
        for code in re.findall(r"^```python\n(.*?)^```", page, re.M | re.S)
        if "responses.create" in code
    ]
    exec(compile(example, "accounts.md", "exec"), {})
    assert sent == listed
