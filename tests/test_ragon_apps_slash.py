"""`/apps` typed in the built `ragon`: the three apps are listed, and a switched-off app loses its tools.

A real terminal session of the real binary on a node. The Google service and the model server are
stand-ins on loopback; the model server keeps the requests, so the tools are read from what the
model was really offered. The launcher declares an app's tools when a session starts, so the request
that must lack them is the next session's (specs/DREAMFERENCE_RAGON_APPS.md §3). A release-gate run
(`RAGON_RELEASE_GATE=1`) fails, not skips, when something it needs is missing.
"""

import json
import os
import threading
import tomllib
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from tests import test_ragon_slash_commands as slash
from tests.test_automation_run_one_real_app_server import StandIn

pytestmark = pytest.mark.installed_binary

GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
# The launcher asks this one address (ragon-rs/apps/src/lib.rs, SERVICE_ADDR); no setting moves it.
GOOGLE_PORT = 8767
ACCOUNT = "apps-marker-7281@example.com"
SCOPES = (
    "https://mail.google.com/",
    "https://www.googleapis.com/auth/drive",
    "https://www.googleapis.com/auth/calendar",
)
GMAIL = {"gmail_search", "gmail_read"}
OTHERS = {"drive_search", "drive_read", "calendar_events", "calendar_search"}
workspace = slash.workspace
codex_home = slash.codex_home


def _missing(reason: str) -> None:
    (pytest.fail if GATE else pytest.skip)(reason)


@pytest.fixture(autouse=True)
def _need_built_ragon() -> None:
    if not os.access(slash.RAGON, os.X_OK):
        _missing(f"no built ragon at {slash.RAGON}")
    elif slash.pexpect is None:
        _missing("pexpect and pyte are not installed")


class GoogleService(BaseHTTPRequestHandler):
    """The status page of the Google service: one account that granted all three apps."""

    def log_message(self, *args: object) -> None:
        pass

    def do_GET(self) -> None:
        body = json.dumps({"accounts": [{"email": ACCOUNT, "scopes": SCOPES}]}).encode()
        self.send_response(200 if self.path == "/status" else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@pytest.fixture
def google_service() -> Iterator[None]:
    try:
        httpd = ThreadingHTTPServer(("127.0.0.1", GOOGLE_PORT), GoogleService)
    except OSError as err:
        _missing(f"port {GOOGLE_PORT}, where ragon looks for the Google service, is taken: {err}")
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    yield
    httpd.shutdown()
    httpd.server_close()


@pytest.fixture
def requests_seen(monkeypatch: pytest.MonkeyPatch) -> Iterator[list[dict]]:
    monkeypatch.setattr(StandIn, "bodies", [])
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    monkeypatch.setattr(slash, "VLLM_HOST", f"http://127.0.0.1:{httpd.server_port}")
    yield StandIn.bodies
    httpd.shutdown()
    httpd.server_close()


@pytest.fixture
def node_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A HOME that is a node's (a client offers no apps), with no app switched by the environment."""
    home = tmp_path / "home"
    (home / ".config" / "dreamference").mkdir(parents=True)
    (home / ".config" / "dreamference" / "node-id").write_text(
        "11111111-2222-4333-8444-555555555555\n"
    )
    monkeypatch.setenv("HOME", str(home))
    for name in ("APPS", "GMAIL", "DRIVE", "CALENDAR", "AIRGAPPED"):
        monkeypatch.delenv(f"DREAMFERENCE_RAGON_{name}", raising=False)


def _offered_tools(session: slash.Session, requests_seen: list[dict]) -> set[str]:
    """Holds one exchange and returns the names of the tools its model request offered."""
    before = len(requests_seen)
    session.converse()
    turns = [b for b in requests_seen[before:] if slash.PING in json.dumps(b.get("input"))]
    assert turns, f"no model request carried the prompt:\n{session.text()}"
    return {tool.get("name") for tool in turns[0].get("tools", [])}


def test_apps_lists_three_and_a_switched_off_app_loses_its_tools(
    google_service: None,
    requests_seen: list[dict],
    node_home: None,
    workspace: Path,
    codex_home: Path,
) -> None:
    session = slash.Session(workspace, codex_home, [])
    try:
        session.wait_ready()
        offered = _offered_tools(session, requests_seen)
        assert offered >= GMAIL | OTHERS, sorted(filter(None, offered))

        session.command("/apps")
        listed = session.wait_for(
            lambda text: all(name in text for name in ("Gmail", "Google Drive", "Google Calendar")),
            timeout=30,
        )
        assert listed, f"/apps did not list the three apps:\n{session.text()}"
        assert ACCOUNT in session.text()

        session.child.send("Gmail")
        session.pump(1.0)
        session.child.send("\r")
        opened = session.wait_for(lambda text: "Disable app" in text, timeout=10)
        assert opened, f"the Gmail page never opened:\n{session.text()}"
        session.child.send("\x1b[B")
        session.pump(0.5)
        session.child.send("\r")
        switched = session.wait_for(lambda text: "Enable app" in text, timeout=10)
        assert switched, f"Gmail was not switched off:\n{session.text()}"
        session.pump(1.0)
    finally:
        session.close()
    config = tomllib.loads((codex_home / "config.toml").read_text(encoding="utf-8"))
    assert config["apps"]["ragon_gmail"]["enabled"] is False

    session = slash.Session(workspace, codex_home, [])
    try:
        session.wait_ready()
        offered = _offered_tools(session, requests_seen)
    finally:
        session.close()
    assert not {name for name in offered if name and "gmail" in name}, sorted(filter(None, offered))
    assert offered >= OTHERS, sorted(filter(None, offered))
