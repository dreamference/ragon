"""A fact saved to memory in one session of the built `ragon` is there in the next one.

Two `ragon app-server` processes, one after the other, on the same scratch CODEX_HOME, against a
stand-in model server on loopback. The stand-in only chooses which memory tool the model calls; the
launcher's memory switches, the tools and the store are the product's. In the first session the
model saves a note; in the second it searches the memories, and what the search returned is in the
request the app-server sends next. With memories turned off the second session is offered no memory
tool and nothing of the fact reaches the model.

Runs with `RAGON_E2E_RAGON` (the release check suites) or `RAGON_BIN` naming a built binary, else
the installed one; with `RAGON_E2E_REQUIRE=1` a missing prerequisite fails instead of skipping.
"""

import json
import os
import shutil
import subprocess
import tempfile
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from conftest import profile_home

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = (
    os.environ.get("RAGON_E2E_RAGON")
    or os.environ.get("RAGON_BIN")
    or CodexBrandedBuilder.executable_path()
)
REQUIRE = os.environ.get("RAGON_E2E_REQUIRE") == "1"
MODEL = "stand-in-model"
FACT = "the staging database is called quokka-7"
SWITCH = "DREAMFERENCE_RAGON_MEMORIES"

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(os.name == "nt", reason="the helper processes need a POSIX home"),
]


def _unavailable() -> str | None:
    if not os.access(RAGON, os.X_OK):
        return f"no built ragon at {RAGON}"
    # A binary built before the launcher had the memory switches cannot be asked about them.
    if SWITCH.encode() not in Path(RAGON).read_bytes():
        return f"{RAGON} was built before memories; run `ragon-admin codex build`"
    return None


class StandIn(BaseHTTPRequestHandler):
    """Answers the request that ends with `prompt` by calling `call`, and every other with text.

    The app-server also asks the model on its own (memory consolidation), so the call is tied to the
    user's words rather than to the order of requests.
    """

    def log_message(self, *args: object) -> None:
        pass

    def do_GET(self) -> None:
        model = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        body = json.dumps({"object": "list", "data": [model]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        server = self.server
        server.bodies.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        number = len(server.bodies)
        if server.prompt and server.prompt in json.dumps(server.bodies[-1]["input"][-1]):
            server.prompt = ""
            item = dict(server.call, type="function_call", call_id=f"call-{number}")
        else:
            text = {"type": "output_text", "text": "done"}
            item = {
                "type": "message",
                "role": "assistant",
                "id": f"msg-{number}",
                "content": [text],
            }
        usage = {
            "input_tokens": 1,
            "output_tokens": 1,
            "total_tokens": 2,
            "input_tokens_details": None,
            "output_tokens_details": None,
        }
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in (
            {"type": "response.created", "response": {"id": f"resp-{number}"}},
            {"type": "response.output_item.done", "item": item},
            {"type": "response.completed", "response": {"id": f"resp-{number}", "usage": usage}},
        ):
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())


class Node:
    """A scratch home and the stand-in model server; `session` runs one app-server on them."""

    def __init__(self, base: Path, server: ThreadingHTTPServer):
        self.base = base
        self.server = server
        (base / "auth.json").write_text(json.dumps({"OPENAI_API_KEY": "sk-test-seeded"}))
        (base / "config.toml").write_text('model_provider = "openai-custom"\n')

    def session(self, prompt: str, call: dict, **env: str) -> list[dict]:
        """One turn in a fresh app-server; returns the model requests that turn made."""
        first = len(self.server.bodies)
        self.server.prompt, self.server.call = prompt, call
        process = subprocess.Popen(
            [RAGON, "app-server"],
            cwd=self.base,
            env={
                "PATH": "/usr/bin:/bin",
                "HOME": str(self.base),
                "CODEX_HOME": str(self.base),
                "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{self.server.server_address[1]}",
                "DREAMFERENCE_CONFIG_PATH": str(self.base / "none.toml"),
                "DREAMFERENCE_RAGON_GMAIL": "false",
                **env,
            },
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        # Ends a session that stops answering, which closes its output and fails the read below.
        watchdog = threading.Timer(120, process.kill)
        watchdog.start()

        def send(message: dict) -> None:
            process.stdin.write(json.dumps(message) + "\n")
            process.stdin.flush()

        def read_until(done: str | int) -> dict:
            for line in process.stdout:
                message = json.loads(line)
                if done in (message.get("id"), message.get("method")):
                    assert "error" not in message, message
                    return message
            raise AssertionError(f"the app-server ended before {done!r}")

        try:
            info = {"name": "t", "title": None, "version": "0"}
            capabilities = {"experimentalApi": True}
            params = {"clientInfo": info, "capabilities": capabilities}
            send({"id": 1, "method": "initialize", "params": params})
            read_until(1)
            send({"method": "initialized"})
            params = {"cwd": str(self.base), "approvalPolicy": "never"}
            send({"id": 2, "method": "thread/start", "params": params})
            thread = read_until(2)["result"]["thread"]["id"]
            text = [{"type": "text", "text": prompt}]
            send({"id": 3, "method": "turn/start", "params": {"threadId": thread, "input": text}})
            read_until("turn/completed")
        finally:
            watchdog.cancel()
            process.kill()
            process.wait(timeout=30)
        # The turn's own requests: the one that carries the prompt and those that follow it up.
        made = [body for body in self.server.bodies[first:] if prompt in json.dumps(body["input"])]
        assert len(made) >= 2, f"the model's tool call was never answered: {len(made)} request(s)"
        return made


@pytest.fixture
def node() -> Iterator[Node]:
    reason = _unavailable()
    if reason:
        (pytest.fail if REQUIRE else pytest.skip)(reason)
    server = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    server.bodies, server.prompt, server.call = [], "", {}
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # Not under /tmp: the app-server refuses to create its helper binaries there.
    cache = profile_home() / ".cache"
    cache.mkdir(exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="ragon-memory-", dir=cache))
    try:
        yield Node(base, server)
    finally:
        server.shutdown()
        shutil.rmtree(base, ignore_errors=True)


def _call(name: str, **arguments: object) -> dict:
    return {"namespace": "memories", "name": name, "arguments": json.dumps(arguments)}


def _save() -> dict:
    return _call("add_ad_hoc_note", filename="2026-01-01T00-00-00-staging.md", note=FACT)


def _search() -> dict:
    return _call("search", queries=["quokka"])


def _offered(request: dict) -> set[str]:
    return {tool.get("name") or tool.get("type") for tool in request["tools"]}


def _tool_outputs(requests: list[dict]) -> str:
    items = [item for request in requests for item in request["input"]]
    return json.dumps(
        [item.get("output") for item in items if item.get("type") == "function_call_output"]
    )


def test_a_note_saved_in_one_session_is_found_in_the_next(node: Node) -> None:
    saved = node.session(f"Remember that {FACT}.", _save())
    assert "memories" in _offered(saved[0]), "memories are on by default"

    later = node.session("What is the staging database called?", _search())
    assert FACT not in json.dumps(later[0]["input"][-1]), "the question does not carry the answer"
    assert FACT in _tool_outputs(later), _tool_outputs(later)


def test_with_memories_off_the_next_session_has_no_trace_of_it(node: Node) -> None:
    node.session(f"Remember that {FACT}.", _save())

    later = node.session("What is the staging database called?", _search(), **{SWITCH: "0"})
    assert "memories" not in _offered(later[0])
    assert FACT not in json.dumps(later)
