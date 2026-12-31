"""The front says how far the load for a question is, so that loading has its own limit (#4844)."""

import json
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from threading import Event, Thread
from pathlib import Path

from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.stage_generator import StageGenerator

# A stage that loads for a while, says so on stderr as the engine does, and only later answers.
STAGE = """
import sys, time
time.sleep(1)
print("stage 0: layers 0-23 of 45, embedding loaded in 1.0 s", file=sys.stderr, flush=True)
time.sleep(1)
print('{"ids": [1]}', flush=True)
"""


class _Tokens:
    def decode(self, ids: list[int]) -> str:
        return "x"


def _seen(generator: StageGenerator, run, until: float = 10.0) -> list[str]:
    """The states `generator.load` goes through while `run` asks a question."""
    import threading

    states: list[str] = []
    thread = threading.Thread(target=run)
    thread.start()
    end = time.monotonic() + until
    while thread.is_alive() and time.monotonic() < end:
        state = generator.load
        if not states or states[-1] != state:
            states.append(state)
        time.sleep(0.02)
    thread.join(until)
    return [*states, generator.load]


def test_the_front_says_loading_then_loaded(tmp_path: Path) -> None:
    generator = StageGenerator(
        [sys.executable, "-c", STAGE], tmp_path, decode=lambda *_: "x"
    )
    generator._command = lambda *_: [  # type: ignore[method-assign]
        sys.executable,
        "-c",
        STAGE + "\nimport pathlib\nif '--out' in sys.argv: "
        "pathlib.Path(sys.argv[-1]).write_text('{\"ids\": [1]}\\n')",
    ]
    states = _seen(generator, lambda: generator.complete([], 8))
    assert states[-3:] == ["loading", "loaded", "idle"]


def test_only_the_admitted_consult_can_read_its_load(tmp_path: Path, monkeypatch) -> None:
    generator = StageGenerator([], tmp_path)
    serving, finish = Event(), Event()

    def complete(*_args):
        generator.load = "loaded"
        serving.set()
        assert finish.wait(10)
        generator.load = "idle"
        return "answer"

    monkeypatch.setattr(generator, "complete", complete)
    front = AdvisorHttpServer(generator, lambda: True, port=0)
    server = Thread(target=front.serve_forever)
    server.start()
    first, second = "a" * 16, "b" * 16

    def request(method, path, consult=None):
        link = HTTPConnection("127.0.0.1", front.port, timeout=10)
        headers = {"X-Ragon-Advisor-Consult": consult} if consult else {}
        try:
            link.request(method, path, '{"messages":[]}' if method == "POST" else None, headers)
            reply = link.getresponse()
            return reply.status, json.loads(reply.read())
        finally:
            link.close()

    with ThreadPoolExecutor() as worker:
        pending = worker.submit(request, "POST", "/v1/chat/completions", first)
        try:
            assert serving.wait(5)
            assert request("POST", "/v1/chat/completions", second)[0] == 429
            _, owner = request("GET", "/v1/models", first)
            _, other = request("GET", "/v1/models", second)
            _, public = request("GET", "/v1/models")
            assert owner["data"][0].get("consult") == first
            assert owner["data"][0]["load"] == "loaded"
            assert "load" not in other["data"][0]
            assert "load" not in public["data"][0]
        finally:
            finish.set()
            front.httpd.shutdown()
            front.httpd.server_close()
            server.join()
        assert pending.result()[0] == 200
