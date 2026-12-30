"""`--adapter` and `/adapter` in the built `ragon`, against a stand-in model gate (tracker #679).

The gate lists the base and one adapter in `/v1/models`, as ModelGateService does, and records the
model id of every `/v1/responses` request that ends in the test's own message: what `ragon` actually
sends is what is checked. No model server is used. `RAGON_BIN` points the tests at a build that is
not installed yet.
"""

import json
import os
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import ClassVar

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from dreamference.swe_bench.swe_bench_runner import SweBenchRunner
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
BASE = "stand-in/adapter-base"
ADAPTER = f"{BASE}+rust"
SAY = "say pong"
EXEC = "Reply with one word: pong"

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(
        not SweBenchRunner.ragon_reads(RAGON, "DREAMFERENCE_RAGON_ADAPTER"),
        reason=f"{RAGON} has no adapters",
    ),
]


def asked_by_the_test(body: dict) -> bool:
    """Whether the request's last input item is a message this file typed."""
    item = (body.get("input") or [{}])[-1]
    texts = [part.get("text") for part in item.get("content") or [] if isinstance(part, dict)]
    return item.get("role") == "user" and texts[-1:] in ([SAY], [EXEC])


class Gate(BaseHTTPRequestHandler):
    """The base and the adapter `rust`; every answer is "pong"."""

    models: ClassVar[list[str]] = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        base = {"id": BASE, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        manifest = {"name": "rust", "version": "1.0.0", "trust": "dreamference"}
        rust = dict(base, id=ADAPTER, parent=BASE, ragon_adapter=manifest)
        body = json.dumps({"object": "list", "data": [base, rust]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        # A session also asks the base model on its own (memory consolidation), at any moment.
        if "responses" in self.path and asked_by_the_test(body):
            Gate.models.append(body.get("model"))
        item = {
            "type": "message",
            "id": "msg_1",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": "pong", "annotations": []}],
        }
        usage = {
            "input_tokens": 10,
            "output_tokens": 5,
            "total_tokens": 15,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        events = [
            {"type": "response.created", "response": {"id": "resp_1"}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {
                "type": "response.completed",
                "response": {"id": "resp_1", "status": "completed", "usage": usage},
            },
        ]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in events:
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())


@pytest.fixture
def node(tmp_path, monkeypatch):
    """A throwaway home and work folder pointed at the gate; returns them."""
    Gate.models = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Gate)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    home, work = tmp_path / "home", tmp_path / "work"
    (home / ".ragon").mkdir(parents=True)
    work.mkdir()
    trusted = f'[projects."{work.resolve()}"]\ntrust_level = "trusted"\n'
    (home / ".ragon" / "config.toml").write_text(trusted, encoding="utf-8")
    for name, value in {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{httpd.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(tmp_path / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
    }.items():
        monkeypatch.setenv(name, value)
    monkeypatch.delenv("DREAMFERENCE_RAGON_ADAPTER", raising=False)
    yield home, work
    httpd.shutdown()


def ask(work, *args: str) -> str:
    """One `ragon exec` turn; returns the model id the gate was asked for."""
    before = len(Gate.models)
    result = subprocess.run(
        [RAGON, *args, EXEC],
        cwd=work,
        capture_output=True,
        text=True,
        timeout=180,
        stdin=subprocess.DEVNULL,
        check=False,
    )
    assert result.returncode == 0, result.stderr[-3000:]
    assert len(Gate.models) > before, "no request reached the gate"
    return Gate.models[-1]


def thread_id(home) -> str:
    """The id of the one thread on record, from its rollout file."""
    (rollout,) = (home / ".ragon" / "sessions").rglob("rollout-*.jsonl")
    return json.loads(rollout.read_text(encoding="utf-8").splitlines()[0])["payload"]["id"]


def test_adapter_flag_changes_the_model_id_sent(node):
    _, work = node
    assert ask(work, "exec", "--skip-git-repo-check") == BASE
    assert ask(work, "--adapter", "rust", "exec", "--skip-git-repo-check") == ADAPTER
    # A name the gate does not list falls back to the base instead of stopping the session.
    assert ask(work, "--adapter", "nope", "exec", "--skip-git-repo-check") == BASE


def test_adapter_command_switches_the_session_and_resume_keeps_it(node, monkeypatch):
    slash = pytest.importorskip("tests.test_ragon_slash_commands")
    monkeypatch.setattr(slash, "VLLM_HOST", os.environ["DREAMFERENCE_VLLM_HOST"])
    monkeypatch.setattr(slash, "RAGON", RAGON)

    home, work = node

    def turn(args: list[str], commands: list[str]) -> str:
        """One TUI session on the gate: types `commands`, then a message; returns the model sent."""
        session = slash.Session(work, home / ".ragon", args)
        try:
            session.wait_ready()
            for command in commands:
                session.command(command)
            before = len(Gate.models)
            session.command(SAY)
            session.wait_idle(timeout=60, started=lambda text: len(Gate.models) > before)
            assert len(Gate.models) > before, session.text()
            return Gate.models[-1]
        finally:
            session.close()

    assert turn([], ["/adapter rust"]) == ADAPTER
    thread = thread_id(home)
    assert turn(["resume", thread], []) == ADAPTER
    assert turn(["resume", thread], ["/adapter off"]) == BASE
    assert turn(["resume", thread], []) == BASE
    # A new session stays on the base: the choice belongs to the thread.
    assert ask(work, "exec", "--skip-git-repo-check") == BASE


class PrintAdapterDropped(AssertionError):
    """The print launcher refused a listed model or used the base instead."""


@pytest.mark.skipif(os.name == "nt", reason="compatibility mode is unavailable on Windows")
@pytest.mark.xfail(
    strict=True, raises=PrintAdapterDropped, reason="bug #5823: print loses adapters"
)
@pytest.mark.parametrize("selection", [("--adapter", "rust"), ("--model", ADAPTER)])
def test_print_selects_the_requested_listed_adapter(node, selection):
    _, work = node
    result = subprocess.run(
        [RAGON, "--compat", "claude", *selection, "-p", "--output-format", "json", EXEC],
        cwd=work,
        capture_output=True,
        text=True,
        timeout=180,
        stdin=subprocess.DEVNULL,
        check=False,
    )
    if result.returncode == 2 and f"--model {ADAPTER} is not served here" in result.stderr:
        raise PrintAdapterDropped(result.stderr)
    assert result.returncode == 0, result.stderr[-3000:]
    output = json.loads(result.stdout)
    assert output["result"] == "pong"
    if Gate.models == [BASE] and BASE in output["modelUsage"]:
        raise PrintAdapterDropped("print ran on the base")
    assert Gate.models == [ADAPTER]
    assert set(output["modelUsage"]) == {ADAPTER}
