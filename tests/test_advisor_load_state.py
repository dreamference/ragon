"""The front says how far the load for a question is, so that loading has its own limit (#4844)."""

import json
import sys
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from pathlib import Path
from threading import Event, Thread

from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.generation_error import GenerationError
from dreamference.advisor.stage_generator import StageGenerator

# A stage that reports its load on stderr as the engine does before answering.
STAGE = """
import sys
print("stage 0: layers 0-23 of 45, embedding loaded in 1.0 s", file=sys.stderr, flush=True)
print('{"ids": [1]}', flush=True)
"""


def test_the_front_says_loading_then_loaded(tmp_path: Path, monkeypatch) -> None:
    states: list[str] = []
    load = property(lambda _: states[-1], lambda _, state: states.append(state))
    monkeypatch.setattr(StageGenerator, "load", load, raising=False)
    generator = StageGenerator([sys.executable, "-c", STAGE], tmp_path, decode=lambda *_: "x")
    generator._command = (
        lambda *_: [  # type: ignore[method-assign]
            sys.executable,
            "-c",
            STAGE + "\nimport pathlib\nif '--out' in sys.argv: "
            "pathlib.Path(sys.argv[-1]).write_text('{\"ids\": [1]}\\n')",
        ]
    )
    assert generator.complete([], 8) == "x"
    assert states == ["idle", "loading", "loaded", "idle"]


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


def test_the_consult_keeps_its_load_while_its_refusal_is_looked_up(
    tmp_path: Path, monkeypatch
) -> None:
    generator = StageGenerator([], tmp_path)
    looking, finish = Event(), Event()

    def complete(*_args):
        generator.load = "loaded"
        raise GenerationError("the stage ended")

    def refusal() -> str:
        looking.set()
        assert finish.wait(10)
        return "one half has drafts"

    monkeypatch.setattr(generator, "complete", complete)
    front = AdvisorHttpServer(generator, lambda: True, port=0, refusal=refusal, known=lambda: "")
    server = Thread(target=front.serve_forever)
    server.start()
    consult = "a" * 16

    def request(method, path):
        link = HTTPConnection("127.0.0.1", front.port, timeout=10)
        body = '{"messages":[]}' if method == "POST" else None
        try:
            link.request(method, path, body, {"X-Ragon-Advisor-Consult": consult})
            reply = link.getresponse()
            return reply.status, json.loads(reply.read())
        finally:
            link.close()

    with ThreadPoolExecutor() as worker:
        pending = worker.submit(request, "POST", "/v1/chat/completions")
        try:
            assert looking.wait(5)
            held = request("GET", "/v1/models")[1]["data"][0]
            finish.set()
            answer = pending.result()
            after = request("GET", "/v1/models")[1]["data"][0]
        finally:
            finish.set()
            front.httpd.shutdown()
            front.httpd.server_close()
            server.join()
    assert (held.get("consult"), held.get("load")) == (consult, "loaded")
    assert answer == (503, {"error": "one half has drafts"})
    assert "consult" not in after
