"""`ragon-admin status` on a server that is too busy for the health check's own request (#2243).

The engine is a real HTTP server on a port of its own. A busy engine leaves the check's one-token
chat waiting; what tells it from one that hangs is work that goes on while it is asked. Each engine
shows that in its own way: SGLang's `/health` answers only after progress, ragon-serve's answers
always and its free cache pages move with every request, vLLM counts tokens at every step.
"""

import contextlib
import itertools
import json
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace

import pytest
from rich.console import Console

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.dreamference_config import DreamferenceConfig
from dreamference.vllm_server import VLLMServerManager, vllm_server_manager

MODEL = "example/served-model"
REQUESTS = 'sglang:num_running_reqs{model_name="m"} %s\nsglang:num_queue_reqs{model_name="m"} %s\n'
# A gauge of SGLang's own, which ragon-serve does not have although it shares the other names.
SGLANG = REQUESTS + 'sglang:token_usage{model_name="m"} 0.5\n'
SERVED = 'sglang:generation_tokens_total{model_name="m"} 40.0\n'
VLLM_SERVED = 'vllm:generation_tokens_total{engine="0"} 40.0\n'
VLLM = 'vllm:num_requests_running{engine="0"} %s\nvllm:num_requests_waiting{engine="0"} %s\n'
# Longer than any wait of the status report, so a report that waits for the chat fails its bound.
STATUS_BOUND_S = 12.0


@pytest.fixture
def engine():
    """A model server that lists one model; each test sets how the rest of it answers.

    `metrics` is the text of every answer, or a function that returns the next one. By default it is
    ragon-serve's, whose `/health` answers always and so proves no progress.
    """
    state = SimpleNamespace(metrics=REQUESTS % ("4.0", "2.0"), health=200, chat=None, models=200)
    release = threading.Event()

    def hold(code):
        """The status `code` at once; None keeps the caller waiting."""
        if code is None:
            release.wait(60)
        return code or 503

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
                self.answer(hold(state.models), json.dumps({"data": [{"id": MODEL}]}).encode())
            elif self.path == "/metrics":
                text = state.metrics() if callable(state.metrics) else state.metrics
                self.answer(200, text.encode())
            elif self.path == "/health":
                self.answer(hold(state.health), b"")
            else:
                self.answer(404, b"")

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.answer(hold(state.chat), b"{}")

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


def advancing(text, series, step=1):
    """The metrics `text` with `series` further on at every answer."""
    values = itertools.count(1000, step)
    return lambda: f"{text}{series} {next(values)}.0\n"


@pytest.mark.parametrize(
    "metrics",
    [
        SGLANG % ("4.0", "0.0"),  # its /health alone says that work goes on
        # ragon-serve counts a request's tokens at its end; its cache pages move meanwhile.
        advancing(REQUESTS % ("1.0", "2.0"), 'ragon:kv_pages_free{model_name="m"}', -2),
        # A lone long prompt takes its pages at once; then it takes the check's own request beside it.
        advancing(REQUESTS % ("1.0", "0.0"), 'sglang:num_running_reqs{model_name="m"}'),
        advancing(REQUESTS % ("4.0", "2.0"), 'ragon:batched_steps_total{model_name="m"}'),
        advancing(VLLM % ("1.0", "3.0"), 'vllm:generation_tokens_total{engine="0"}'),
        advancing(VLLM % ("1.0", "3.0"), 'vllm:kv_cache_usage_perc{engine="0"}'),
    ],
)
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
        {"metrics": SGLANG % ("1.0", "0.0") + SERVED, "health": 503},  # its own warm-up counts too
        {"chat": 500},  # an error is an answer, not a wait
    ],
)
def test_without_the_servers_own_word_a_slow_answer_is_not_busy(engine, report, without):
    vars(engine).update(without)

    status, text = report()

    assert (status["healthy"], status["busy"]) == (False, False)
    assert "Starting (Initializing container...)" in text


@pytest.mark.parametrize(
    "stalled",
    [
        {"metrics": REQUESTS % ("4.0", "2.0") + SERVED},  # ragon-serve's /health answers always
        {"metrics": REQUESTS % ("1.0", "0.0")},  # its first request, not counted yet
        {"metrics": VLLM % ("1.0", "3.0")},  # vLLM's says only that no error ended the engine
        {"metrics": SGLANG % ("4.0", "2.0"), "health": None},  # SGLang's waits for progress too
        {"metrics": VLLM % ("1.0", "3.0") + VLLM_SERVED, "health": 503},  # its engine ended
        {"metrics": SGLANG % ("0.0", "0.0") + SERVED},  # nothing in hand, and no answer
        {"metrics": SGLANG % ("4.0", "2.0") + SERVED, "models": None},  # nor a list of models
    ],
)
def test_a_server_that_served_and_makes_no_progress_is_neither_busy_nor_starting(
    engine, report, stalled
):
    vars(engine).update(stalled)

    for _ in range(2):
        status, text = report()
        assert (status["healthy"], status["busy"]) == (False, False)
        assert status["loading_status"] is None
        assert "Not answering" in text
        assert "Starting" not in text


def test_requests_that_only_arrive_are_no_progress(engine, report):
    arrivals = itertools.count(1)
    engine.metrics = lambda: REQUESTS % ("4.0", next(arrivals)) + SERVED

    status, text = report()

    assert status["busy"] is False
    assert "Not answering" in text


ANSWERED = 'INFO:     127.0.0.1:40512 - "POST /v1/chat/completions HTTP/1.1" 200 OK'
LOADING = "Loading safetensors checkpoint shards:  50% Completed | 2/4"


@pytest.mark.parametrize(
    ("log", "shown"),
    [
        ([LOADING, ANSWERED, "Decode batch, #running-req: 4"], "Not answering"),
        ([ANSWERED, LOADING], "Starting (Loading safetensors"),  # started again since
        ([ANSWERED.replace("200 OK", "503 Service Unavailable")], "Starting (Initializing"),
    ],
)
def test_a_silent_server_is_judged_by_what_its_log_says_last(engine, monkeypatch, log, shown):
    """Neither its counters nor its models answer, so only the container's log is left."""
    engine.metrics, engine.models = "", None

    def run(argv, **_):
        answer = "\n".join(log)
        if argv[1] == "inspect":  # a whole description is a list, here an empty one
            answer = "true" if "-f" in argv else "[]"
        return subprocess.CompletedProcess(argv, 0, stdout=answer, stderr="")

    monkeypatch.setattr(vllm_server_manager.subprocess, "run", run)
    status = VLLMServerManager(host=engine.host).get_server_status()
    out = Console(record=True, width=200)
    out.print(
        DreamferenceCLIController._agent_status_table(
            DreamferenceConfig(vllm_host=engine.host), status
        )
    )
    assert shown in out.export_text()


def test_a_docker_that_lists_the_container_but_not_its_log_does_not_hold_the_status(
    tmp_path, monkeypatch
):
    docker = tmp_path / "docker"
    docker.write_text(
        '#!/bin/sh\nif [ "$1" = inspect ]; then echo true; else exec sleep 25; fi\n',
        encoding="utf-8",
    )
    docker.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")

    began = time.monotonic()
    assert VLLMServerManager._container_loading_status("dreamference-vllm-1") is None
    assert time.monotonic() - began < STATUS_BOUND_S


def test_a_docker_that_does_not_answer_does_not_hold_the_status(tmp_path, monkeypatch):
    docker = tmp_path / "docker"
    docker.write_text("#!/bin/sh\nexec sleep 25\n", encoding="utf-8")
    docker.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tmp_path}:/usr/bin:/bin")

    began = time.monotonic()
    assert VLLMServerManager._container_loading_status("dreamference-vllm-1") is None
    assert time.monotonic() - began < STATUS_BOUND_S
