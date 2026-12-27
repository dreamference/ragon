"""`ragon-admin status` on a server that is too busy for the health check's own request (#2243).

The engine is a real HTTP server on a port of its own. A busy engine leaves the check's one-token
chat waiting; what tells it from one that is starting or hung is what it says itself: requests that
run or queue in `/metrics`, `/health` that answers, and the models it lists.
"""

import contextlib
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace

import pytest
from rich.console import Console

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.dreamference_config import DreamferenceConfig
from dreamference.vllm_server import VLLMServerManager

MODEL = "example/served-model"
SGLANG = 'sglang:num_running_reqs{model_name="m"} %s\nsglang:num_queue_reqs{model_name="m"} %s\n'
VLLM = 'vllm:num_requests_running{engine="0"} %s\nvllm:num_requests_waiting{engine="0"} %s\n'
# Longer than any wait of the status report, so a report that waits for the chat fails its bound.
STATUS_BOUND_S = 12.0


@pytest.fixture
def engine():
    """A model server that lists one model; each test sets how the rest of it answers."""
    state = SimpleNamespace(metrics=SGLANG % ("4.0", "2.0"), health=200, chat=None)
    release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def answer(self, status, body):
            # The check hangs up when its time is over.
            with contextlib.suppress(OSError):
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        def do_GET(self):
            if self.path == "/v1/models":
                self.answer(200, json.dumps({"data": [{"id": MODEL}]}).encode())
            elif self.path == "/metrics":
                self.answer(200, state.metrics.encode())
            elif self.path == "/health":
                if state.health is None:
                    release.wait(60)
                self.answer(state.health or 503, b"")
            else:
                self.answer(404, b"")

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            if state.chat is None:
                release.wait(60)
            self.answer(state.chat or 503, b"{}")

        def log_message(self, *args):
            """Keep the test's output clean."""

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    state.host = f"http://127.0.0.1:{server.server_port}"
    yield state
    release.set()
    server.shutdown()
    server.server_close()


@pytest.fixture
def report(engine, monkeypatch):
    """The status of `engine`, whose container's log says no loading stage; and its shown text."""
    monkeypatch.setattr(
        VLLMServerManager,
        "_container_loading_status",
        staticmethod(lambda name: "Initializing container..."),
    )

    def read():
        began = time.monotonic()
        status = VLLMServerManager(host=engine.host).get_server_status()
        assert time.monotonic() - began < STATUS_BOUND_S
        out = Console(record=True, width=200)
        config = DreamferenceConfig(vllm_host=engine.host)
        out.print(DreamferenceCLIController._agent_status_table(config, status))
        return status, out.export_text()

    return read


@pytest.mark.parametrize("metrics", [SGLANG % ("4.0", "0.0"), VLLM % ("0.0", "3.0")])
def test_a_server_with_requests_in_hand_is_busy_and_not_starting(engine, report, metrics):
    engine.metrics = metrics

    status, text = report()

    assert (status["healthy"], status["busy"]) == (True, True)
    assert status["models"] == [MODEL]
    assert status["loading_status"] is None
    assert "Online, busy" in text and MODEL in text
    assert "Starting" not in text


def test_a_server_that_answers_the_check_is_online_and_not_called_busy(engine, report):
    engine.chat = 200

    status, text = report()

    assert (status["healthy"], status["busy"]) == (True, False)
    assert "Online (" in text


@pytest.mark.parametrize(
    "without",
    [
        {"metrics": SGLANG % ("0.0", "0.0")},  # nothing runs: the check's chat is not behind anyone
        {"metrics": ""},  # an engine that says nothing of its requests
        {"health": 503},  # it says itself that it is not ready
        {"health": None},  # hung with requests in hand: its health does not answer either
        {"chat": 500},  # an error is an answer, not a wait
    ],
)
def test_without_the_servers_own_word_a_slow_answer_is_not_busy(engine, report, without):
    vars(engine).update(without)

    status, text = report()

    assert (status["healthy"], status["busy"]) == (False, False)
    assert "Starting (Initializing container...)" in text


def test_a_docker_that_does_not_answer_does_not_hold_the_status(tmp_path, monkeypatch):
    docker = tmp_path / "docker"
    docker.write_text("#!/bin/sh\nexec sleep 25\n", encoding="utf-8")
    docker.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")

    began = time.monotonic()
    assert VLLMServerManager._container_loading_status("dreamference-vllm-1") is None
    assert time.monotonic() - began < STATUS_BOUND_S
