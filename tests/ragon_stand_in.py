"""A loopback model server that scripts what the built `ragon` is asked to do.

The first user message names one shell command; the model calls the shell tool with it and then
answers "done". A message with a script (`JS:`) goes to the code tool instead. Every request is
kept, so a test reads exactly what the model was given.
"""

from __future__ import annotations

import json
import os
import shutil
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MODEL = "stand-in-model"
RUN = "RUN:"
JS = "JS:"


class StandInModel(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), _Handler)
        self.requests: list[dict] = []
        self.probes: list[str] = []

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.server_port}"

    def __enter__(self) -> StandInModel:
        threading.Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *args: object) -> None:
        self.shutdown()
        self.server_close()

    def tool_outputs(self) -> list[str]:
        """The text of every shell result the model was given, each once."""
        seen: dict[str, str] = {}
        for request in self.requests:
            for item in request.get("input", []):
                if item.get("type", "").endswith("_call_output"):
                    seen[item["call_id"]] = (
                        json.dumps(item["output"])
                        if not isinstance(item["output"], str)
                        else item["output"]
                    )
        return list(seen.values())


class _Handler(BaseHTTPRequestHandler):
    server: StandInModel

    def log_message(self, *args: object) -> None:
        pass

    def _reply(self, body: bytes, kind: str = "application/json", status: int = 200) -> None:
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        if self.path == "/v1/models":
            data = {"data": [{"id": MODEL, "max_model_len": 65536}]}
            self._reply(json.dumps(data).encode())
        elif self.path.startswith("/probe"):
            self.server.probes.append(self.path)
            self._reply(b"reached")
        else:
            self._reply(b"{}", status=404)

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if not self.path.startswith("/v1/responses"):
            self._reply(b"{}", status=404)
            return
        self.server.requests.append(body)
        events = [
            {"type": "response.created", "response": {"id": "resp"}},
            {"type": "response.output_item.done", "item": self._item(body)},
            {"type": "response.completed", "response": {"id": "resp"}},
        ]
        data = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events)
        self._reply(data.encode(), "text/event-stream")

    def _item(self, body: dict) -> dict:
        items = body.get("input", [])
        last = items[-1] if items else {}
        text = "".join(
            part.get("text", "")
            for part in (last.get("content") or [] if last.get("role") == "user" else [])
        )
        names = {tool.get("name") for tool in body.get("tools", [])}
        # The client also sends side requests that offer no shell; only the turn itself runs one.
        if RUN in text and "exec_command" in names:
            return {
                "type": "function_call",
                "id": "fc",
                "call_id": f"call_{len(self.server.requests)}",
                "name": "exec_command",
                "arguments": json.dumps({"cmd": text.split(RUN, 1)[1].strip()}),
            }
        if JS in text and "exec" in names:
            return {
                "type": "custom_tool_call",
                "id": "ctc",
                "call_id": f"call_{len(self.server.requests)}",
                "name": "exec",
                "input": text.split(JS, 1)[1].strip(),
            }
        return {
            "type": "message",
            "id": "msg",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "done"}],
        }


def ragon_home(root: Path, config: str = "") -> tuple[Path, Path, dict[str, str]]:
    """A scratch home, project folder and environment for one `ragon` run.

    Args:
        root: An empty directory the test owns.
        config: TOML for the home's `config.toml`.

    Returns:
        The project folder, the Ragon home, and the whole child environment.
    """
    # Codex looks a folder's trust up by its real path; on macOS /var is a link to /private/var.
    root = root.resolve()
    home, project, codex_home = root / "home", root / "project", root / "home" / ".ragon"
    for folder in (home, project, codex_home):
        folder.mkdir(parents=True, exist_ok=True)
    (codex_home / "config.toml").write_text(
        config + f'\n[projects."{project}"]\ntrust_level = "trusted"\n', encoding="utf-8"
    )
    bin_dir = root / "bin"
    bin_dir.mkdir(exist_ok=True)
    # No container is reachable from a test.
    docker = bin_dir / "docker"
    docker.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    docker.chmod(0o755)
    python_dir = str(Path(shutil.which("python3") or "/usr/bin/python3").parent)
    env = {
        "HOME": str(home),
        "CODEX_HOME": str(codex_home),
        "PATH": os.pathsep.join((str(bin_dir), python_dir, os.defpath)),
        "TERM": "xterm-256color",
        "TMPDIR": str(root),
    }
    return project, codex_home, env
