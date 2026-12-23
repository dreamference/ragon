"""A real `ragon app-server` against a real throw-away model server that serves model B only.

The fault (0.9.10.1): a trusted home holds plain Codex's own `.codex/config.toml`, whose
`model_catalog_json` names a catalog with an old model A. Codex reads that file as a project layer
over Ragon's `config.toml`, so the app-server listed A alone and the page's picker offered it; a
turn sent with the picked A ended in "404 The model `A` does not exist".
The launcher now names its own catalog on the command line for every prompt
(ragon-rs/src/lib.rs), which a project layer cannot replace.

Nothing here is mocked: the model server is an HTTP server on a loopback port that answers
`/v1/models` and streams `/v1/responses` for B and answers 404 for anything else, exactly as
vLLM, SGLang and ragon-serve do for a model they do not serve; the agent is the built `ragon`.
It needs that binary, so it runs only when `RAGON_E2E_BIN` names one (the release build, or a
build of this tree); the rest of the suite never starts a process like it.
"""

from __future__ import annotations

import json
import os
import subprocess
import threading
import time
from collections.abc import Callable
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final

import pytest

RAGON_BIN: Final[str] = os.environ.get("RAGON_E2E_BIN", "")
OLD: Final[str] = "old-org/model-a"
SERVED: Final[str] = "new-org/model-b"
TURN_TIMEOUT_S: Final[float] = 120.0

GATE: Final[bool] = os.environ.get("RAGON_RELEASE_GATE") == "1"

pytestmark = [pytest.mark.installed_binary]


@pytest.fixture(autouse=True)
def built_ragon() -> None:
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if RAGON_BIN and Path(RAGON_BIN).is_file():
        return
    reason = "needs a built ragon named by RAGON_E2E_BIN"
    if GATE:
        pytest.fail(reason)
    pytest.skip(reason)


class ModelServer:
    """A loopback model server that serves one model; the requests it got, by model."""

    def __init__(
        self,
        model: str,
        usage: dict[str, Any] | None = None,
        reply: Callable[[dict[str, Any]], str] | None = None,
    ) -> None:
        self.model = model
        reply = reply or (lambda body: f"hello from {body['model']}")
        usage = usage or {"input_tokens": 5, "output_tokens": 3, "total_tokens": 8}
        self.asked: list[str] = []
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args: object) -> None:
                return

            def _json(self, code: int, body: dict[str, Any]) -> None:
                data = json.dumps(body).encode()
                self.send_response(code)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self) -> None:
                if self.path.rstrip("/").endswith("/v1/models"):
                    self._json(
                        200, {"object": "list", "data": [{"id": server.model, "object": "model"}]}
                    )
                else:
                    self._json(404, {"error": "not here"})

            def do_POST(self) -> None:
                body = json.loads(
                    self.rfile.read(int(self.headers.get("content-length", "0"))) or b"{}"
                )
                model = str(body.get("model"))
                server.asked.append(model)
                if model != server.model:
                    message = f"The model `{model}` does not exist or you do not have access to it."
                    self._json(
                        404,
                        {
                            "object": "error",
                            "message": message,
                            "type": "NotFoundError",
                            "code": 404,
                        },
                    )
                    return
                item = {
                    "type": "message",
                    "role": "assistant",
                    "id": "msg_1",
                    "content": [{"type": "output_text", "text": reply(body)}],
                }
                events = [
                    {"type": "response.created", "response": {"id": "r1", "output": []}},
                    {"type": "response.output_item.done", "item": item},
                    {
                        "type": "response.completed",
                        "response": {"id": "r1", "output": [item], "usage": usage},
                    },
                ]
                self.send_response(200)
                self.send_header("content-type", "text/event-stream")
                self.end_headers()
                for event in events:
                    self.wfile.write(
                        f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode()
                    )
                    self.wfile.flush()

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.httpd.server_address[1]}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()


class AppServer:
    """`ragon app-server` over stdio, in `home`, working in `cwd`."""

    def __init__(self, home: Path, cwd: Path, model_url: str) -> None:
        env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("CODEX_", "RAGON_", "DREAMFERENCE_", "OPENAI_"))
        }
        env.update(HOME=str(home), RUST_LOG="warn", DREAMFERENCE_VLLM_HOST=model_url)
        self.errors = (home / "app-server.err").open("a")
        self.process = subprocess.Popen(
            [RAGON_BIN, "app-server"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.errors,
            cwd=cwd,
            env=env,
            text=True,
        )
        self.next_id = 0
        self.notifications: list[dict[str, Any]] = []
        self.request(
            "initialize",
            {
                "clientInfo": {"name": "stale-model-e2e", "version": "1"},
                "capabilities": {"experimentalApi": True},
            },
        )
        self._write({"method": "initialized"})

    def _write(self, message: dict[str, Any]) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def _read(self) -> dict[str, Any]:
        assert self.process.stdout is not None
        line = self.process.stdout.readline()
        if not line:
            raise AssertionError("the app-server closed its output")
        message = json.loads(line)
        if "method" in message and "id" in message:
            self._write(
                {"id": message["id"], "error": {"code": -32601, "message": "not answered here"}}
            )
        elif "method" in message:
            self.notifications.append(message)
        return message

    def request(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        self.next_id += 1
        self._write({"id": self.next_id, "method": method, "params": params})
        while True:
            message = self._read()
            if message.get("id") == self.next_id and "method" not in message:
                assert "error" not in message, f"{method}: {message['error']}"
                return message["result"]

    def turn(self, thread_id: str, model: str | None = None) -> dict[str, Any]:
        params: dict[str, Any] = {
            "threadId": thread_id,
            "input": [{"type": "text", "text": "hi", "text_elements": []}],
        }
        if model:
            params["model"] = model
        self.request("turn/start", params)
        deadline = time.monotonic() + TURN_TIMEOUT_S
        while time.monotonic() < deadline:
            for message in self.notifications:
                if (
                    message["method"] == "turn/completed"
                    and message["params"]["threadId"] == thread_id
                ):
                    self.notifications.remove(message)
                    return message["params"]["turn"]
            self._read()
        raise AssertionError("the turn did not end")

    def close(self) -> None:
        if self.process.stdin:
            self.process.stdin.close()
        try:
            self.process.wait(15)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(5)
        self.errors.close()


def trusted_home(root: Path) -> Path:
    """A home whose own folder is a trusted project, as `ragon` leaves it once trusted there."""
    home = root / "home"
    (home / ".ragon").mkdir(parents=True)
    (home / ".ragon" / "config.toml").write_text(f'[projects."{home}"]\ntrust_level = "trusted"\n')
    return home


def test_a_stale_codex_catalog_in_a_trusted_home_never_reaches_a_turn(tmp_path: Path) -> None:
    home = trusted_home(tmp_path)
    old = ModelServer(OLD)
    try:
        # Yesterday: the server served A; a thread ran on it and recorded A.
        agent = AppServer(home, home, old.url)
        thread = agent.request("thread/start", {"cwd": str(home)})["thread"]["id"]
        assert agent.turn(thread)["status"] == "completed"
        agent.close()
        assert old.asked and set(old.asked) == {OLD}, old.asked
    finally:
        old.close()
    # Plain Codex's own catalog in the home names A, the way the user's had it.
    (home / ".codex").mkdir()
    (home / ".codex" / "model_catalog.json").write_text(
        (home / ".ragon" / "model_catalog.json").read_text()
    )
    (home / ".codex" / "config.toml").write_text(
        f'model_catalog_json = "{home / ".codex" / "model_catalog.json"}"\n'
    )
    assert OLD in (home / ".codex" / "model_catalog.json").read_text()

    served = ModelServer(SERVED)
    agent = AppServer(home, home, served.url)
    try:
        # The picker's list is the served model alone.
        listed = [entry["id"] for entry in agent.request("model/list", {})["data"]]
        assert listed == [SERVED], listed
        # A new thread with no model named runs on B.
        fresh = agent.request("thread/start", {"cwd": str(home)})
        assert fresh["model"] == SERVED
        turn = agent.turn(fresh["thread"]["id"])
        assert turn["status"] == "completed", turn.get("error")
        # The stored thread that names A, resumed as the page resumes it, completes on B.
        resumed = agent.request("thread/resume", {"threadId": thread, "model": SERVED})
        assert resumed["model"] == SERVED
        turn = agent.turn(thread)
        assert turn["status"] == "completed", turn.get("error")
        assert served.asked and set(served.asked) == {SERVED}, served.asked
    finally:
        agent.close()
        served.close()
