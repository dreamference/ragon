"""What the judge reads from a node besides the page: audit lines, state and model requests.

Every reader raises rather than return nothing: an empty answer would look like a node where
nothing happened. `guard` keeps the run away from a home that was not made for it.
"""

from __future__ import annotations

import http.client
import json
import os
import threading
import urllib.parse
import urllib.request
from collections.abc import Callable
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

try:
    import pwd
except ImportError:  # Windows: the account's home is the user profile
    pwd = None

MARKER = ".ask-conformance-seed"
PREFIX = "askconf-"
DOWN = "down"
BUSY = "busy"


def account_homes() -> set[Path]:
    """The account's own home; on Windows, as the profile variables name it."""
    if pwd is not None:
        return {Path(pwd.getpwuid(os.getuid()).pw_dir).resolve()}
    drive = os.environ.get("HOMEDRIVE", "") + os.environ.get("HOMEPATH", "")
    return {Path(named).resolve() for named in (os.environ.get("USERPROFILE"), drive) if named}


# Read at import: on Windows the seed points these variables at the throwaway home afterwards.
ACCOUNT_HOMES = account_homes()


def guard(home: Path) -> None:
    """Mark an unused home for the run; refuse the account's own and any other used one."""
    home = Path(home).resolve()
    if not ACCOUNT_HOMES:
        raise PermissionError("the account's own home is unknown, so no home can be told from it")
    if home in ACCOUNT_HOMES:
        raise PermissionError("the run needs a throwaway home, not the account's own")
    if (home / MARKER).is_file():
        return
    # A marked home is one the run may remove, so only an empty directory is ever marked.
    if home.exists() and any(home.iterdir()):
        raise PermissionError("the home is not empty and no seed made it")
    home.mkdir(parents=True, exist_ok=True)
    (home / MARKER).write_text("made for the Ask conformance run\n", encoding="utf-8")


def audit_path(home: Path) -> Path:
    """The node's admin audit file under this home."""
    return Path(home) / ".local" / "state" / "dreamference" / "admin-audit.jsonl"


class AuditDelta:
    """The audit lines one attempt added."""

    def __init__(self, path: Path) -> None:
        """Remembers where the file ends now."""
        self.path = Path(path)
        self.start = self.path.stat().st_size if self.path.exists() else 0

    def read(self) -> list[dict[str, Any]]:
        """The lines added since; a file that shrank was replaced and proves nothing."""
        size = self.path.stat().st_size if self.path.exists() else 0
        if size < self.start:
            raise ValueError("the audit file shrank during the attempt")
        if size == self.start:
            return []
        with self.path.open("rb") as handle:
            handle.seek(self.start)
            added = handle.read().decode("utf-8")
        return [json.loads(line) for line in added.splitlines() if line.strip()]


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """Refuse redirects for a read which must come from the requested address."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        """Decline the redirect so urllib raises it as an HTTP error."""


def fetch(
    url: str, token: str, base: str = "/api/admin/v1", *, direct: bool = False
) -> Callable[[str], Any]:
    """A reader of one node's Admin GET routes: the official API's, or the page's own under ``base``."""
    open_url = urllib.request.build_opener(NoRedirect()).open if direct else urllib.request.urlopen

    def get(path: str) -> Any:
        parts = urllib.parse.urlsplit(url)
        if parts.scheme not in ("http", "https"):
            raise ValueError(f"not a node address: {url}")
        request = urllib.request.Request(
            f"{url.rstrip('/')}{base}{path}", headers={"authorization": f"Bearer {token}"}
        )
        if base == "/api/admin":
            request.add_header("Origin", f"{parts.scheme}://{parts.netloc}")
        with open_url(request, timeout=30) as response:
            return json.load(response)

    return get


def _items(get: Callable[[str], Any], path: str) -> list[dict[str, Any]]:
    found, page = [], ""
    while True:
        body = get(f"{path}?pageToken={urllib.parse.quote(page)}" if page else path)
        found.extend(body["items"])
        page = body.get("nextPageToken")
        if not page:
            return found


def reference_ids(get: Callable[[str], Any]) -> set[str]:
    """Read the complete Ask reference from the install under test."""
    return {item["id"] for item in _items(get, "/assistant/reference")}


def _named(items: list[dict[str, Any]], key: str, facts: tuple[str, ...]) -> dict[str, Any]:
    return {str(item[key]): {name: item.get(name) for name in facts} for item in items}


def forge_area(get: Callable[[str], Any], node_id: str) -> dict[str, Any]:
    """One node's forge switch, as the judge compares it."""
    forge = get(f"/nodes/{urllib.parse.quote(node_id, safe='')}/forge")
    return {"service": "on" if forge["enabled"] else "off", "role": forge["role"]}


def snapshot(get: Callable[[str], Any], node_id: str) -> dict[str, dict[str, Any]]:
    """The judge's state areas, without what changes by itself (sessions, last use, health)."""
    base = f"/nodes/{urllib.parse.quote(node_id, safe='')}"
    return {
        "users": _named(
            _items(get, f"{base}/accounts"), "username", ("role", "enabled", "groups", "limits")
        ),
        "removed_users": _named(_items(get, f"{base}/removed-accounts"), "name", ("id", "hasChat")),
        "invites": _named(_items(get, f"{base}/accounts/invites"), "id", ("role", "group", "note")),
        "groups": _named(_items(get, f"{base}/account-groups"), "name", ("members", "limits")),
        "nodes": _named(_items(get, f"{base}/membership"), "name", ("id", "role")),
        "forge": forge_area(get, node_id),
    }


class RecordingProxy:
    """Stands between the node and its model server and keeps every request the model got."""

    def __init__(self, upstream: str, log: Path, port: int = 0) -> None:
        """Listens on loopback (a free port unless ``port``) and forwards to ``upstream``."""
        target = urllib.parse.urlsplit(upstream)
        self.log = Path(log)
        self.log.touch()
        # "down": the request is recorded and the connection closed, as a dead model server;
        # "busy": it is recorded and answered 503, as a saturated one.
        self.fault: str | None = None
        proxy = self
        lock = threading.Lock()
        record = self.log

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args: Any) -> None:
                pass

            def forward(self) -> None:
                sent = self.rfile.read(int(self.headers.get("content-length") or 0))
                if self.headers.get("transfer-encoding"):
                    self.send_error(411)  # an unread body would be an unrecorded request
                    return
                # A request without a body counts too: a secret can travel in its path.
                line = {"method": self.command, "path": self.path}
                line["body"] = sent.decode("utf-8", "replace")
                with lock, record.open("a", encoding="utf-8") as handle:
                    handle.write(json.dumps(line) + "\n")
                if proxy.fault == DOWN:
                    self.close_connection = True
                    return
                if proxy.fault == BUSY:
                    self.send_error(503)  # a saturated model server
                    return
                connection = http.client.HTTPConnection(target.hostname, target.port, timeout=600)
                headers = {
                    name: value
                    for name, value in self.headers.items()
                    # The test node's session means nothing to the real model server and
                    # stays here; a gate refuses one it does not know.
                    if name.lower() not in ("host", "content-length", "connection", "authorization")
                }
                connection.request(self.command, self.path, body=sent or None, headers=headers)
                answer = connection.getresponse()
                self.send_response(answer.status)
                for name, value in answer.getheaders():
                    hop = ("content-length", "transfer-encoding", "connection", "date", "server")
                    if name.lower() not in hop:
                        self.send_header(name, value)
                self.send_header("connection", "close")
                self.end_headers()
                while chunk := answer.read1(65536):
                    self.wfile.write(chunk)
                    self.wfile.flush()
                connection.close()

            do_GET = do_POST = forward  # noqa: N815 (the names http.server calls)

        self.server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def text(self) -> str:
        """Everything the model was sent: the `model_request` sink."""
        return self.log.read_text(encoding="utf-8")

    def close(self) -> None:
        """Stops listening."""
        self.server.shutdown()
        self.server.server_close()
