"""The two routes of the launcher client."""

import json
import subprocess
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler

from dreamference.advisor.generation_error import GenerationError
from dreamference.advisor.http_constants import (
    CHAT_PATH,
    DEFAULT_MAX_NEW,
    MAX_BODY,
    MODEL_ID,
    MODELS_PATH,
)


class AdvisorHttpHandler(BaseHTTPRequestHandler):
    """The two routes of the launcher client; the server object carries the generator."""

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        """Silences the access log."""

    def _send(self, status: int, body: dict) -> None:
        raw = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        """`/v1/models`: the model, ready while the peer's link port accepts."""
        if self.path != MODELS_PATH:
            self._send(HTTPStatus.NOT_FOUND, {"error": "not found"})
            return
        state = "ready" if self.server.generator.peer_up() else "loading"  # type: ignore[attr-defined]
        self._send(HTTPStatus.OK, {"data": [{"id": MODEL_ID, "object": "model", "state": state}]})

    def _request(self) -> tuple[list[dict], int, str] | None:
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 < length <= MAX_BODY:
                return None
            request = json.loads(self.rfile.read(length))
            if not isinstance(request, dict):
                return None
            effort = request.get("reasoning_effort", "low")  # Earlier clients omitted the field.
            if effort not in ("low", "high"):
                return None
            return (
                list(request["messages"]),
                int(request.get("max_tokens") or DEFAULT_MAX_NEW),
                effort,
            )
        except (ValueError, KeyError, TypeError):
            return None

    def do_POST(self) -> None:
        """`/v1/chat/completions`: one completion through the stage program; one at a time."""
        if self.path != CHAT_PATH:
            self._send(HTTPStatus.NOT_FOUND, {"error": "not found"})
            return
        parsed = self._request()
        if parsed is None:
            self._send(HTTPStatus.BAD_REQUEST, {"error": "bad request"})
            return
        busy = self.server.busy  # type: ignore[attr-defined]
        if not busy.acquire(blocking=False):
            self._send(HTTPStatus.TOO_MANY_REQUESTS, {"error": "busy"})
            return
        try:
            text = self.server.generator.complete(*parsed)  # type: ignore[attr-defined]
        except (GenerationError, OSError, subprocess.SubprocessError) as error:
            self._send(HTTPStatus.SERVICE_UNAVAILABLE, {"error": str(error)})
            return
        finally:
            busy.release()
        message = {"role": "assistant", "content": text}
        self._send(
            HTTPStatus.OK, {"model": MODEL_ID, "choices": [{"index": 0, "message": message}]}
        )
