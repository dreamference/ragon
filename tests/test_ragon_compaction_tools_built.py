"""The built `ragon` compacts with the tools of the turn (patch 0027).

`ragon exec` runs against a loopback stand-in model server. Its first answer is a command call whose
usage is over the compaction limit, so the turn compacts before it goes on. The stand-in keeps every
request: the compaction request must carry the same tool list as the request before it, byte for
byte, or the server's prefix cache is thrown away on every compaction.

The binary is `RAGON_E2E_RAGON`. Without it the test skips, unless `RAGON_REQUIRE_BUILT=1`, which the
release job sets.
"""

import json
import os
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.audit.egress_audit import EgressAudit

BINARY = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_REQUIRE_BUILT") == "1"
MODEL = "stand-in/compaction-model"
LIMIT = 30000
ANSWER = "the stand-in is done"

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(not BINARY and not REQUIRED, reason="set RAGON_E2E_RAGON to a built ragon"),
]


def usage(total: int) -> dict:
    return {
        "input_tokens": total - 10,
        "output_tokens": 10,
        "total_tokens": total,
        "input_tokens_details": {"cached_tokens": 0},
        "output_tokens_details": {"reasoning_tokens": 0},
    }


def message(text: str) -> dict:
    return {
        "type": "message",
        "role": "assistant",
        "id": "msg_1",
        "content": [{"type": "output_text", "text": text}],
    }


def shell_call(tools: list[dict]) -> dict:
    """A call of whichever command tool this request offers."""
    names = {tool.get("name") for tool in tools}
    for name, arguments in (
        ("exec_command", {"cmd": "true"}),
        ("shell_command", {"command": "true"}),
        ("shell", {"command": ["true"]}),
    ):
        if name in names:
            return {
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_1",
                "name": name,
                "arguments": json.dumps(arguments),
            }
    raise AssertionError(f"no command tool offered: {sorted(map(str, names))}")


class StandIn(BaseHTTPRequestHandler):
    bodies: ClassVar[list[dict]] = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        body = json.dumps(
            {
                "object": "list",
                "data": [
                    {"id": MODEL, "object": "model", "owned_by": "ragon", "max_model_len": 65536}
                ],
            }
        ).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        StandIn.bodies.append(body)
        number = len(StandIn.bodies)
        if number == 1:
            item, total = shell_call(body["tools"]), LIMIT * 2
        else:
            item, total = message(ANSWER), 100
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        rid = f"resp_{number}"
        for kind, fields in (
            ("response.created", {"response": {"id": rid}}),
            ("response.output_item.done", {"item": item}),
            (
                "response.completed",
                {"response": {"id": rid, "status": "completed", "usage": usage(total)}},
            ),
        ):
            self.wfile.write(f"data: {json.dumps({'type': kind, **fields})}\n\n".encode())


@pytest.fixture
def node():
    StandIn.bodies = []
    server = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


def test_the_compaction_request_keeps_the_tools_of_the_turn(node, tmp_path):
    assert Path(BINARY).is_file(), f"RAGON_E2E_RAGON is not a built ragon: {BINARY!r}"
    repo, _, env = EgressAudit.prepare_session(str(tmp_path / "work"), node)
    env["HOME"] = str(tmp_path / "home")
    Path(env["HOME"]).mkdir()
    done = subprocess.run(
        [
            BINARY,
            "exec",
            "--skip-git-repo-check",
            "-c",
            f"model_auto_compact_token_limit={LIMIT}",
            "run true",
        ],
        cwd=repo,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=240,
    )
    assert done.returncode == 0, done.stderr[-2000:]
    # The turn, the compaction, the turn going on.
    assert len(StandIn.bodies) >= 3, done.stderr[-2000:]
    turn, compaction = StandIn.bodies[0], StandIn.bodies[1]
    # The second request is the summarization one: it ends with the request to summarize.
    assert "COMPACTION" in json.dumps(compaction["input"][-1]).upper(), compaction["input"][-1]
    assert turn["tools"]
    assert compaction["tools"] == turn["tools"]
