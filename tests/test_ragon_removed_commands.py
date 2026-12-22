"""The vendor commands Ragon removed stay removed in the built `ragon`.

The built binary runs on a pseudo-terminal against a stand-in model server on a loopback port, with
a throwaway HOME and CODEX_HOME. Each removed command (patches 0009, 0010, 0012 and the import
command) is typed: the popup must not offer it and submitting it must be refused, with no model
turn. `test_ragon_slash_commands.py` covers the same commands but needs a live model server, so no
workflow runs it. `RAGON_BIN` names the binary; with `RAGON_RELEASE_GATE=1` a missing one fails.
"""

import json
import os
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import ClassVar

import pytest

from tests import test_ragon_slash_commands as terminal
from tests.test_ragon_slash_commands import codex_home, workspace  # noqa: F401 (fixtures)

pytestmark = pytest.mark.installed_binary

MODEL = "stand-in/removed-commands"
REMOVED = ("feedback", "voice", "approve", "import")


class StandIn(BaseHTTPRequestHandler):
    """Lists one model; any POST is a turn, which a refused command must not start."""

    turns: ClassVar[list[str]] = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        listed = {"id": MODEL, "object": "model", "owned_by": "sglang", "max_model_len": 65536}
        body = json.dumps({"object": "list", "data": [listed]}).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        StandIn.turns.append(self.path)
        self.send_response(503)
        self.send_header("Content-Length", "0")
        self.end_headers()


@pytest.fixture
def session(monkeypatch, tmp_path: Path, workspace: Path, codex_home: Path):  # noqa: F811
    missing = terminal.pexpect is None or not os.access(terminal.RAGON, os.X_OK)
    if missing and os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(f"RAGON_RELEASE_GATE=1 but {terminal.RAGON} or pexpect/pyte is missing")
    if missing:
        pytest.skip(f"needs pexpect, pyte and a built ragon at {terminal.RAGON} (RAGON_BIN)")
    server = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    StandIn.turns = []
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(terminal, "VLLM_HOST", f"http://127.0.0.1:{server.server_address[1]}")
    running = terminal.Session(workspace, codex_home, [])
    try:
        running.wait_ready()
        yield running
    finally:
        running.child.terminate(force=True)
        server.shutdown()
        server.server_close()


def test_a_command_ragon_offers_is_accepted(session):
    """The control: without it a composer that refuses everything would pass the cases below."""
    session.command("/status")
    assert session.wait_for(lambda text: "Model:" in text, timeout=20), session.text()
    assert "Unrecognized command" not in session.text()


@pytest.mark.parametrize("name", REMOVED)
def test_a_removed_command_is_not_offered_and_is_refused(session, name: str):
    session.child.send(f"/{name}")
    session.pump(1.5)
    # The composer itself shows the typed command once; a popup row would show it again.
    assert session.text().count(f"/{name}") == 1, session.text()
    session.child.send("\r")
    assert session.wait_for(lambda text: "Unrecognized command" in text, timeout=15), session.text()
    assert StandIn.turns == [], session.text()
