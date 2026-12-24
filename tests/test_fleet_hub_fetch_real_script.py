"""Row 143: `DOWNLOAD_SCRIPT` runs for real, with real Python and `huggingface_hub`.

`FleetHubFetch.download` builds the shell line the node runs; here a session executes that exact
line in `sh` (the node's venv python is a symlink to this interpreter) against a local HTTP
stand-in for the Hub, so a syntax error, a changed argv order or a wrong exit code fails.
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.node.fleet_hub_fetch import NOT_ON_HUB, FleetHubFetch

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="The download uses POSIX sh")

REPO = "org/m"
REVISION = "a" * 40
BODY = b"weights" * 50
ETAG = hashlib.sha256(BODY).hexdigest()


class _Hub(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _send(self, code, body=b"", headers=None):
        self.send_response(code)
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        if self.path.startswith("/api/models/org/rejected"):
            self._send(400, b"{}")
        elif (
            not self.path.startswith(f"/api/models/{REPO}") and f"/{REPO}/resolve/" not in self.path
        ):
            self._send(404, b"{}", {"X-Error-Code": "RepoNotFound"})
        elif "/tree/" in self.path:
            tree = [{"type": "file", "path": "weights.bin", "size": len(BODY), "oid": ETAG}]
            self._send(200, json.dumps(tree).encode(), {"Content-Type": "application/json"})
        elif self.path.startswith("/api/models/"):
            info = {
                "id": REPO,
                "sha": REVISION,
                "siblings": [{"rfilename": "weights.bin"}],
            }
            self._send(200, json.dumps(info).encode(), {"Content-Type": "application/json"})
        else:
            self._send(
                200,
                BODY,
                {
                    "ETag": f'"{ETAG}"',
                    "X-Repo-Commit": REVISION,
                    "Content-Type": "application/octet-stream",
                },
            )


@pytest.fixture
def hub_endpoint(monkeypatch):
    with ThreadingHTTPServer(("localhost", 0), _Hub) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        monkeypatch.setenv("HF_ENDPOINT", f"http://localhost:{server.server_port}")
        monkeypatch.setenv("HF_HUB_OFFLINE", "0")
        try:
            yield
        finally:
            server.shutdown()
            thread.join()


class ShellSession:
    """Runs the generated line in a real shell on a home whose venv python is a wrapper for this interpreter."""

    host = "house-1"

    def __init__(self, home: Path):
        python = home / ".local/share/dreamference/venv/bin/python"
        python.parent.mkdir(parents=True)
        python.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
        python.chmod(0o755)
        self.home = home
        self.lines: list[str] = []

    def run(self, script, input_text=None, timeout=None, **kwargs):
        self.lines.append(script)
        return subprocess.run(
            ["sh", "-c", script],
            env={
                **os.environ,
                "HOME": str(self.home),
                "HF_HOME": str(self.home / ".cache" / "hub"),
                "HF_TOKEN": "",
                "HF_HUB_DISABLE_IMPLICIT_TOKEN": "1",
                "NO_PROXY": "localhost",
            },
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )


def _fetch(tmp_path):
    session = ShellSession(tmp_path / "home")
    cache = tmp_path / "hub"
    fetch = FleetHubFetch(session, str(cache), cache, sleep=lambda _s: None)
    return fetch, cache, session


def test_the_remote_script_downloads_a_snapshot_from_the_hub(tmp_path, hub_endpoint):
    fetch, cache, _ = _fetch(tmp_path)
    assert fetch.download(REPO, REVISION) == 0
    snapshot = cache / "models--org--m" / "snapshots" / REVISION / "weights.bin"
    assert snapshot.read_bytes() == BODY


def test_the_remote_script_exits_not_on_hub_for_an_unknown_repository(tmp_path, hub_endpoint):
    fetch, _, session = _fetch(tmp_path)
    assert fetch.download("org/missing", REVISION) == NOT_ON_HUB
    assert len(session.lines) == 1  # not retried


def test_the_remote_script_exits_one_on_other_hub_errors(tmp_path, hub_endpoint):
    fetch, _, session = _fetch(tmp_path)
    assert fetch.download("org/rejected", REVISION) == 1
    assert len(session.lines) > 1  # retried until the attempts ran out
