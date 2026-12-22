"""Capture a SQLite board and token-count events from a Ragon v0.9.10.1 run.

On Linux, use the published launcher for the current architecture and run from
the repository root in an isolated network namespace:

    bwrap --unshare-net --bind / / --dev /dev --proc /proc -- \
        python3 ragon-rs/vectors/desktop/generate.py /path/to/ragon ragon-rs/vectors/desktop

The mock answers only on loopback. Ragon creates a thread and a reply in a
disposable home. The capture keeps a SQLite backup and only the token events,
so no machine-specific session metadata is copied.
"""

import json
import os
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LOOPBACK = socket.inet_ntoa(socket.INADDR_LOOPBACK.to_bytes(4, "big"))
MODELS = "/v1/models"
METRICS = "/metrics"
RESPONSES = "/v1/responses"
EXPECTED_TOTAL = 144
EXPECTED_STEPS = 3
TOKEN_COUNT = "token_count"


def post(step: int, arguments: dict[str, str]) -> dict[str, str]:
    """Build the streamed function call for the board's post tool."""
    return {
        "type": "function_call",
        "name": "post",
        "namespace": "collaboration",
        "call_id": f"fixture-call-{step}",
        "arguments": json.dumps(arguments),
    }


class Responses(BaseHTTPRequestHandler):
    """Serve the scripted turn over the Responses API."""

    steps = 0
    board: Path

    def reply(self, body: bytes, content_type: str = "application/json") -> None:
        """Write one complete HTTP response."""
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        """Report the fixture model and its context size."""
        if self.path == MODELS:
            self.reply(
                b'{"data":[{"id":"fixture-model","owned_by":"sglang","max_model_len":262144}]}'
            )
        elif self.path == METRICS:
            self.reply(b"sglang:max_total_num_tokens 262144\n", "text/plain")
        else:
            self.send_error(404)

    def do_POST(self) -> None:
        """Stream a board tool call or the final answer."""
        if self.path != RESPONSES:
            self.send_error(404)
            return
        self.rfile.read(int(self.headers["Content-Length"]))
        step = type(self).steps
        type(self).steps += 1
        if step == 0:
            item = post(step, {"new_channel_name": "fixture", "text": "Fixture thread."})
        elif step == 1:
            with closing(sqlite3.connect(f"file:{self.board}?mode=ro", uri=True)) as db:
                root = db.execute("SELECT id FROM posts").fetchone()[0]
            item = post(step, {"thread_id": root, "text": "Fixture reply."})
        else:
            item = {
                "type": "message",
                "role": "assistant",
                "id": "fixture-message",
                "content": [{"type": "output_text", "text": "Fixture complete."}],
            }
        usage = {
            "input_tokens": 40 + step,
            "output_tokens": 7,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
            "total_tokens": 47 + step,
        }
        response = {"id": f"fixture-response-{step}"}
        events = [
            {"type": "response.created", "response": response},
            {"type": "response.output_item.done", "item": item},
            {"type": "response.completed", "response": {**response, "usage": usage}},
        ]
        body = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events)
        self.reply(body.encode(), "text/event-stream")


def capture(ragon: str, output: Path) -> None:
    """Run the launcher against the scripted endpoint and export its artifacts."""
    with tempfile.TemporaryDirectory(prefix="ragon-fixture-") as directory:
        home = Path(directory)
        state = home / "state"
        state.mkdir()
        board = state / "agent_message_board_1.sqlite"
        Responses.board = board
        Responses.steps = 0
        with ThreadingHTTPServer((LOOPBACK, 0), Responses) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            env = {
                "HOME": str(home),
                "CODEX_HOME": str(state),
                "PATH": os.defpath,
                "TZ": "UTC",
                "COORD_JOB_ID": os.environ.get("COORD_JOB_ID", ""),
                "DREAMFERENCE_VLLM_HOST": f"http://{LOOPBACK}:{server.server_port}",
            }
            try:
                subprocess.run(
                    [
                        ragon,
                        "exec",
                        "--skip-git-repo-check",
                        "--disable",
                        "code_mode",
                        "--enable",
                        "multi_agent_v2",
                        "--enable",
                        "agent_message_board",
                        "Generate a synthetic fixture.",
                    ],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    check=True,
                    timeout=60,
                )
            finally:
                server.shutdown()

        assert Responses.steps == EXPECTED_STEPS, Responses.steps
        (rollout,) = (state / "sessions").rglob("rollout-*.jsonl")
        events = [
            line
            for line in rollout.read_text(encoding="utf-8").splitlines()
            if json.loads(line).get("payload", {}).get("type") == TOKEN_COUNT
        ]
        assert (
            events
            and json.loads(events[-1])["payload"]["info"]["total_token_usage"]["total_tokens"]
            == EXPECTED_TOTAL
        )
        output.mkdir(parents=True, exist_ok=True)
        # SQLite backup captures committed rows even when Ragon leaves a WAL behind.
        with (
            closing(sqlite3.connect(f"file:{board}?mode=ro", uri=True)) as db,
            closing(sqlite3.connect(output / board.name)) as snapshot,
        ):
            assert db.execute("SELECT COUNT(*) FROM posts").fetchone() == (2,)
            db.backup(snapshot)
            snapshot.execute("PRAGMA journal_mode=DELETE")
        (output / "rollout-token-count.jsonl").write_text(
            "\n".join(events) + "\n", encoding="utf-8"
        )


if __name__ == "__main__":
    capture(str(Path(sys.argv[1]).resolve()), Path(sys.argv[2]))
