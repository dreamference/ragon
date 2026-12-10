"""The request handler of the challenge-only responder: GET and HEAD of one answer, nothing else."""

import re
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from typing import Final

PREFIX: Final[str] = "/.well-known/acme-challenge/"
TOKEN: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_-]{1,128}")
MAX_ANSWER: Final[int] = 4096


class ChallengeHandler(BaseHTTPRequestHandler):
    """Answers `PREFIX<token>` from `folder` (set by the subclass); 404 for the rest, 405 for other verbs."""

    folder: Path

    def log_message(self, *_args: object) -> None:
        """Silent: the admin command prints its own sentences."""

    def _body(self) -> bytes | None:
        """The answer for the requested token, None for anything that is not a kept answer."""
        path = self.path.split("?", 1)[0]
        token = path[len(PREFIX) :] if path.startswith(PREFIX) else ""
        if not TOKEN.fullmatch(token):
            return None
        file = self.folder / token
        if file.is_symlink() or not file.is_file() or file.stat().st_size > MAX_ANSWER:
            return None
        return file.read_bytes()

    def _answer(self, *, head: bool) -> None:
        """Sends the answer, or 404."""
        body = self._body()
        if body is None:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if not head:
            self.wfile.write(body)

    def _refuse(self) -> None:
        """405 with the verbs that are allowed."""
        self.send_response(405)
        self.send_header("Allow", "GET, HEAD")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self) -> None:
        """Answer with the body."""
        self._answer(head=False)

    def do_HEAD(self) -> None:
        """Answer without the body."""
        self._answer(head=True)

    def do_POST(self) -> None:
        """Refused."""
        self._refuse()

    def do_PUT(self) -> None:
        """Refused."""
        self._refuse()

    def do_DELETE(self) -> None:
        """Refused."""
        self._refuse()

    def do_PATCH(self) -> None:
        """Refused."""
        self._refuse()

    def do_OPTIONS(self) -> None:
        """Refused."""
        self._refuse()
