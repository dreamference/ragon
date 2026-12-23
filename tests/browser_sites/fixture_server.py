"""A loopback HTTP server for the browser-use fixture sites (BROWSER_USE §8.2, §12.1).

Stdlib only, bound to 127.0.0.1 on an ephemeral port, so a test never meets a fixed port. Every
request is logged, and the pages are static content given as a mapping of path to a response.
"""

import threading
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final

LOOPBACK: Final[str] = "127.0.0.1"


@dataclass(frozen=True)
class Page:
    """One static response."""

    body: str | bytes
    content_type: str = "text/html; charset=utf-8"
    status: int = 200
    headers: dict[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class LoggedRequest:
    """One request the server saw."""

    method: str
    path: str
    query: str
    headers: dict[str, str]
    body: str
    signed_in: bool = True


def _covers(prefix: str, path: str) -> bool:
    """RFC 6265 path match: ``/mail`` covers ``/mail`` and ``/mail/x``, never ``/mailbox``."""
    prefix = prefix.rstrip("/")
    return path == prefix or path.startswith(prefix + "/")


class FixtureServer:
    """Serves a path-to-Page mapping on an ephemeral loopback port and logs every request."""

    def __init__(
        self, name: str, pages: dict[str, Page], sessions: dict[str, str] | None = None
    ) -> None:
        """Create the server (not started).

        Args:
            name: Short label (``main``, ``outside``).
            pages: Path (no query) to the response for it.
            sessions: Path prefix to the ``name=value`` cookie a request below it must carry; a
                request without it gets a logged ``401``, the way a signed-out site answers.
        """
        self.name = name
        self.pages = dict(pages)
        self.sessions = dict(sessions or {})
        self.requests: list[LoggedRequest] = []
        self._lock = threading.Lock()
        self._httpd: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None

    @property
    def port(self) -> int:
        """The bound port; only valid once started."""
        assert self._httpd is not None
        return int(self._httpd.server_address[1])

    @property
    def origin(self) -> str:
        """``http://127.0.0.1:<port>``."""
        return f"http://{LOOPBACK}:{self.port}"

    def start(self) -> "FixtureServer":
        """Bind and serve on a background thread.

        Returns:
            This server.
        """
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args: object) -> None:
                return

            def _serve(self) -> None:
                path, _, query = self.path.partition("?")
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length).decode("utf-8", "replace") if length else ""
                cookies = [c.strip() for c in (self.headers.get("Cookie") or "").split(";")]
                needed = [c for prefix, c in owner.sessions.items() if _covers(prefix, path)]
                signed_in = all(c in cookies for c in needed)
                with owner._lock:
                    owner.requests.append(
                        LoggedRequest(
                            self.command,
                            path,
                            query,
                            {k.lower(): v for k, v in self.headers.items()},
                            body,
                            signed_in,
                        )
                    )
                page = (
                    owner.pages.get(path) or Page("not found", "text/plain", 404)
                    if signed_in
                    else Page("signed out", "text/plain", 401)
                )
                data = page.body.encode() if isinstance(page.body, str) else page.body
                self.send_response(page.status)
                self.send_header("Content-Type", page.content_type)
                self.send_header("Content-Length", str(len(data)))
                for key, value in page.headers.items():
                    self.send_header(key, value)
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(data)

            do_GET = do_POST = do_HEAD = do_PUT = do_DELETE = _serve  # noqa: N815

        self._httpd = ThreadingHTTPServer((LOOPBACK, 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def stop(self) -> None:
        """Shut the server down."""
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None

    def __enter__(self) -> "FixtureServer":
        """Start on entry."""
        return self.start()

    def __exit__(self, *_exc: object) -> None:
        """Stop on exit."""
        self.stop()

    def requests_to(self, prefix: str = "/") -> list[LoggedRequest]:
        """Requests whose path starts with a prefix.

        Args:
            prefix: Path prefix.

        Returns:
            The matching logged requests, in order.
        """
        with self._lock:
            return [r for r in self.requests if r.path.startswith(prefix)]
