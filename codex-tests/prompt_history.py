"""Check the model-facing input of two Work turns against a disposable Responses fixture.

Run with: python3 codex-tests/prompt_history.py /path/to/built/ragon
"""

import argparse
import hashlib
import json
import os
import queue
import re
import shlex
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

PROMPTS = ("First synthetic question", "Second synthetic question")
ANSWER = "Synthetic answer"
MODELS_PATH = "/v1/models"
RESPONSES_PATH = "/v1/responses"
COMPLETED = "completed"
ERROR = "error"
HOOK_FLAG = "--hook"


def hook_output() -> None:
    """Emit different context for each synthetic prompt."""
    prompt = json.load(sys.stdin)["prompt"]
    sys.stdout.write(
        json.dumps(
            {
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": f"Hook note for {prompt}",
                }
            }
        )
    )


def write_hook_config(home: Path) -> None:
    """Install and trust the fixture hook in the disposable agent home."""
    command = shlex.join([sys.executable, str(Path(__file__).resolve()), HOOK_FLAG])
    handler = {"async": False, "command": command, "timeout": 5, "type": "command"}
    identity = {"event_name": "user_prompt_submit", "hooks": [handler]}
    canonical = json.dumps(identity, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    digest = hashlib.sha256(canonical.encode()).hexdigest()
    config = home / "config.toml"
    key = json.dumps(f"{config}:user_prompt_submit:0:0")
    config.write_text(
        f"[[hooks.UserPromptSubmit]]\n"
        f"[[hooks.UserPromptSubmit.hooks]]\n"
        f'type = "command"\ncommand = {json.dumps(command)}\ntimeout = 5\n'
        f'[hooks.state.{key}]\ntrusted_hash = "sha256:{digest}"\n',
        encoding="utf-8",
    )


class ResponsesFixture(BaseHTTPRequestHandler):
    """Serve a synthetic model listing and deterministic SSE answers."""

    requests: list[bytes]

    def log_message(self, _format: str, *args: object) -> None:
        """Keep fixture requests out of test output."""

    def send_body(self, body: bytes, content_type: str) -> None:
        """Write one complete fixture response."""
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        """Return the synthetic model listing."""
        if self.path == MODELS_PATH:
            self.send_body(b'{"data":[{"id":"synthetic-model"}]}', "application/json")
        else:
            self.send_error(404)

    def do_POST(self) -> None:
        """Capture a model request and return its synthetic answer."""
        if self.path != RESPONSES_PATH:
            self.send_error(404)
            return
        self.requests.append(self.rfile.read(int(self.headers["Content-Length"])))
        response_id = f"synthetic-{len(self.requests)}"
        events = [
            {"type": "response.created", "response": {"id": response_id}},
            {
                "type": "response.output_item.done",
                "item": {
                    "type": "message",
                    "role": "assistant",
                    "id": f"message-{response_id}",
                    "content": [{"type": "output_text", "text": ANSWER}],
                },
            },
            {"type": "response.completed", "response": {"id": response_id}},
        ]
        data = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events)
        self.send_body(data.encode(), "text/event-stream")


def drive_turns(binary: Path, root: Path, address: str) -> None:
    """Use one app-server session and wait for each turn to complete."""
    home = root / "agent"
    home.mkdir()
    write_hook_config(home)
    env = {
        "PATH": os.defpath,
        "HOME": str(root),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": address,
        "DREAMFERENCE_RAGON_MEMORIES": "0",
    }
    received: queue.Queue[dict[str, Any] | None] = queue.Queue()
    with subprocess.Popen(
        [str(binary), "app-server"],
        cwd=root,
        env=env,
        text=True,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    ) as process:
        assert process.stdin is not None and process.stdout is not None

        def read_events() -> None:
            try:
                for line in process.stdout:
                    received.put(json.loads(line))
            finally:
                received.put(None)

        def send(**message: object) -> None:
            process.stdin.write(json.dumps(message) + "\n")
            process.stdin.flush()

        def receive(field: str, value: str | int) -> dict[str, Any]:
            deadline = time.monotonic() + 30
            while True:
                message = received.get(timeout=max(0, deadline - time.monotonic()))
                assert message is not None, f"app-server exited waiting for {field}={value}"
                if message.get(field) == value:
                    assert ERROR not in message, message[ERROR]
                    return message

        threading.Thread(target=read_events, daemon=True).start()
        try:
            send(
                id=1,
                method="initialize",
                params={"clientInfo": {"name": "prompt-history", "version": "1"}},
            )
            receive("id", 1)
            send(method="initialized")
            send(id=2, method="thread/start", params={"cwd": str(root)})
            thread = receive("id", 2)["result"]["thread"]["id"]
            for index, prompt in enumerate(PROMPTS, start=3):
                send(
                    id=index,
                    method="turn/start",
                    params={
                        "threadId": thread,
                        "input": [{"type": "text", "text": prompt, "text_elements": []}],
                    },
                )
                turn = receive("id", index)["result"]["turn"]["id"]
                completed = receive("method", "turn/completed")["params"]["turn"]
                assert completed["id"] == turn and completed["status"] == COMPLETED, completed
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def model_input(request: bytes) -> tuple[bytes, list[dict[str, Any]]]:
    """Get the wire bytes inside the input array and decode the items for content checks."""
    text = request.decode()
    match = re.search(r'"input"\s*:\s*(?=\[)', text)
    assert match is not None, "model request has no input array"
    items, end = json.JSONDecoder().raw_decode(text, match.end())
    assert items == json.loads(request)["input"], "captured the wrong input array"
    return text[match.end() + 1 : end - 1].encode(), items


def check_history(requests: list[bytes]) -> None:
    """Compare the original input bytes and require both distinct hook notes."""
    assert len(requests) == len(PROMPTS), f"expected two model requests, got {len(requests)}"
    (first_bytes, first), (second_bytes, second) = map(model_input, requests)

    def contains(items: list[dict[str, Any]], role: str, text: str) -> bool:
        return any(
            item.get("role") == role
            and any(text in part.get("text", "") for part in item.get("content", []))
            for item in items
        )

    assert second_bytes.startswith(first_bytes + b","), (
        "second model input changed bytes in the first turn's history"
    )
    tail = second[len(first) :]
    assert contains(first, "user", PROMPTS[0])
    assert contains(first, "developer", f"Hook note for {PROMPTS[0]}")
    assert contains(tail, "assistant", ANSWER)
    assert contains(tail, "user", PROMPTS[1])
    assert contains(tail, "developer", f"Hook note for {PROMPTS[1]}")


def main(binary: Path) -> None:
    """Capture and verify the two requests."""
    ResponsesFixture.requests = []
    with (
        tempfile.TemporaryDirectory() as temp,
        ThreadingHTTPServer(
            ("localhost", 0),
            ResponsesFixture,
        ) as server,
    ):
        server_thread = threading.Thread(target=server.serve_forever)
        server_thread.start()
        try:
            host, port = server.server_address
            drive_turns(binary, Path(temp), f"http://{host}:{port}")
        finally:
            server.shutdown()
            server_thread.join()
    check_history(ResponsesFixture.requests)
    sys.stdout.write("PASS: the second model input preserved every first-turn item byte for byte\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="?")
    parser.add_argument(HOOK_FLAG, action="store_true", help=argparse.SUPPRESS)
    options = parser.parse_args()
    if options.hook:
        hook_output()
    elif options.binary:
        main(options.binary.resolve(strict=True))
    else:
        parser.error("provide a built ragon binary")
