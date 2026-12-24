"""An MCP tool offered to the built `ragon` can be called by the model (patch 0020, ragon-tools).

The local model servers render only `function` tools and drop Codex's `namespace` entries without
a word, so `ragon` declares each MCP tool as a function under its flat name and gives a call to
that name its namespace back. This runs `ragon exec` for real with one stand-in MCP server (stdio)
and a stand-in model on loopback that calls the flat name: the server must receive the call, and its
result must be in the next request.

Runs with `RAGON_E2E_RAGON` (the release check suites) or `RAGON_BIN` naming a built binary, else
the installed one; with `RAGON_E2E_REQUIRE=1` a missing binary fails instead of skipping.
"""

import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import ClassVar

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = (
    os.environ.get("RAGON_E2E_RAGON")
    or os.environ.get("RAGON_BIN")
    or CodexBrandedBuilder.executable_path()
)
REQUIRE = os.environ.get("RAGON_E2E_REQUIRE") == "1"
MODEL = "stand-in-model"
TOOL = "lookup_widget"
RESULT = "widget-alpha-weighs-42-grams"

pytestmark = [pytest.mark.installed_binary, built_here(RAGON)]

MCP_SERVER = f"""
import json, sys

log = open(sys.argv[1], "a", encoding="utf-8")
for line in sys.stdin:
    message = json.loads(line)
    log.write(line)
    log.flush()
    if "id" not in message:
        continue
    method, params = message.get("method"), message.get("params") or {{}}
    if method == "initialize":
        result = {{
            "protocolVersion": params.get("protocolVersion", "2025-06-18"),
            "capabilities": {{"tools": {{}}}},
            "serverInfo": {{"name": "standin", "version": "1"}},
        }}
    elif method == "tools/list":
        schema = {{"type": "object", "properties": {{"name": {{"type": "string"}}}}}}
        tool = {{
            "name": {TOOL!r},
            "description": "Look a widget up.",
            "inputSchema": schema,
            "annotations": {{"readOnlyHint": True}},
        }}
        result = {{"tools": [tool]}}
    elif method == "tools/call":
        result = {{"content": [{{"type": "text", "text": {RESULT!r}}}], "isError": False}}
    else:
        result = {{}}
    print(json.dumps({{"jsonrpc": "2.0", "id": message["id"], "result": result}}), flush=True)
"""


class Model(BaseHTTPRequestHandler):
    """Calls the MCP tool by its flat name on the first request and answers on the next."""

    bodies: ClassVar[list[dict]] = []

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
        Model.bodies.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        rid = f"resp_{len(Model.bodies)}"
        if len(Model.bodies) == 1:
            item = {
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_widget",
                "name": TOOL,
                "arguments": json.dumps({"name": "alpha"}),
                "status": "completed",
            }
        else:
            content = [{"type": "output_text", "text": "done", "annotations": []}]
            item = {"type": "message", "id": "msg_1", "role": "assistant", "content": content}
        usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        events = [
            {"type": "response.created", "response": {"id": rid}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": {"id": rid, "usage": usage}},
        ]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in events:
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
        self.wfile.flush()


@pytest.fixture
def server():
    Model.bodies = []
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield httpd
    httpd.shutdown()


def test_the_model_calls_an_mcp_tool_by_its_flat_name_and_reads_the_result(server, tmp_path):
    if not os.access(RAGON, os.X_OK):
        (pytest.fail if REQUIRE else pytest.skip)(f"no built ragon at {RAGON}")
    home, work = tmp_path / "home", tmp_path / "work"
    (home / ".ragon").mkdir(parents=True)
    work.mkdir()
    script, log = tmp_path / "mcp_server.py", tmp_path / "mcp.log"
    script.write_text(MCP_SERVER, encoding="utf-8")
    (home / ".ragon" / "config.toml").write_text(
        "[mcp_servers.standin]\n"
        f"command = {json.dumps(sys.executable)}\n"
        f"args = {json.dumps([str(script), str(log)])}\n"
        "required = true\n",
        encoding="utf-8",
    )
    env = {
        "PATH": "/usr/bin:/bin",
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{server.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(tmp_path / "none.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    run = subprocess.run(
        [
            RAGON,
            "exec",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "What does widget alpha weigh?",
        ],
        cwd=work,
        env=env,
        capture_output=True,
        text=True,
        timeout=180,
        stdin=subprocess.DEVNULL,
    )
    assert run.returncode == 0, run.stderr[-3000:]

    received = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
    calls = [m["params"] for m in received if m.get("method") == "tools/call"]
    assert [(c["name"], c["arguments"]) for c in calls] == [(TOOL, {"name": "alpha"})], run.stderr[
        -3000:
    ]

    offered = [t for t in Model.bodies[0]["tools"] if t.get("name") == TOOL]
    assert [t["type"] for t in offered] == ["function"], "the tool is offered under its flat name"
    assert len(Model.bodies) == 2
    outputs = [i for i in Model.bodies[1]["input"] if i.get("type") == "function_call_output"]
    assert [o["call_id"] for o in outputs] == ["call_widget"]
    assert RESULT in json.dumps(outputs[0]["output"])
