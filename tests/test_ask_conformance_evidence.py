"""The seed and the evidence readers of the Ask conformance run, without a node."""

import importlib.util
import json
import os
import socket
import sys
import threading
import urllib.request
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import ask_conformance_evidence as evidence
import ask_conformance_seed
import pytest
from ask_conformance_evidence import MARKER, AuditDelta, RecordingProxy, guard, snapshot
from ask_conformance_seed import seed

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.accounts import AdminAccounts


def test_a_home_the_seed_did_not_make_is_refused(tmp_path):
    # The suite's HOME is a temporary one; the account's own comes from the password database.
    with pytest.raises(PermissionError, match="throwaway"):
        guard(next(iter(evidence.ACCOUNT_HOMES)))
    used = tmp_path / "used"
    (used / ".local" / "share" / "dreamference").mkdir(parents=True)
    with pytest.raises(PermissionError):
        guard(used)
    assert not (used / MARKER).exists()
    guard(tmp_path / "new")
    (tmp_path / "new" / ".local" / "state" / "dreamference").mkdir(parents=True)
    guard(tmp_path / "new")


def test_without_pwd_the_profile_is_the_home_that_is_refused(tmp_path, monkeypatch):
    monkeypatch.setitem(sys.modules, "pwd", None)  # what an import of it meets on Windows
    monkeypatch.setenv("USERPROFILE", str(tmp_path / "profile"))
    monkeypatch.delenv("HOMEDRIVE", raising=False)
    monkeypatch.delenv("HOMEPATH", raising=False)
    spec = importlib.util.spec_from_file_location("evidence_no_pwd", evidence.__file__)
    windows = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(windows)
    assert windows.pwd is None
    monkeypatch.setenv("USERPROFILE", str(tmp_path / "run"))  # as the seed does, after import
    with pytest.raises(PermissionError, match="throwaway"):
        windows.guard(tmp_path / "profile")
    windows.guard(tmp_path / "run")
    monkeypatch.setattr(windows, "ACCOUNT_HOMES", set())
    with pytest.raises(PermissionError, match="unknown"):
        windows.guard(tmp_path / "other")
    assert not (tmp_path / "other").exists()


@pytest.mark.parametrize(("system", "profile"), [("nt", "run"), ("posix", "before")])
def test_the_seed_points_the_process_at_the_home(tmp_path, monkeypatch, system, profile):
    monkeypatch.setenv("HOME", "before")
    monkeypatch.setenv("USERPROFILE", "before")
    home = tmp_path / "run"
    home.mkdir()
    with monkeypatch.context() as patched:
        patched.setattr(ask_conformance_seed.os, "name", system)
        resolved = Path.resolve(home)
        patched.setattr(Path, "resolve", lambda self: resolved)
        assert ask_conformance_seed.use_home(home) == resolved
    assert os.environ["HOME"] == str(resolved)
    assert os.environ["USERPROFILE"] == (str(resolved) if profile == "run" else "before")


def test_the_seed_makes_what_the_cases_name(tmp_path):
    values = seed(tmp_path / "home")
    accounts = AdminAccounts(tmp_path / "home")
    store = AccountsStore(accounts.store_path)
    try:
        assert store.user_by_name(values["$admin_user"])["role"] == "admin"
        assert store.verify_password(values["$admin_user"], values["$step_up_password"])
        listed = accounts._run_action(store, "x", "node.group.list", {}, stepped=True)
        invites = accounts._run_action(store, "x", "node.user.invites", {}, stepped=True)
    finally:
        store.db.close()
    for named in (values["$selected_group"], values["$group_b"]):
        assert named in json.dumps(listed)
    assert "askconf-pending" in json.dumps(invites)
    assert len({values[name] for name in values}) == len(values)


def test_the_audit_delta_is_only_what_the_attempt_added(tmp_path):
    path = tmp_path / "audit.jsonl"
    path.write_text('{"action":"old"}\n', encoding="utf-8")
    delta = AuditDelta(path)
    assert delta.read() == []
    with path.open("a", encoding="utf-8") as handle:
        handle.write('{"action":"new"}\n')
    assert delta.read() == [{"action": "new"}]
    path.write_text("", encoding="utf-8")
    with pytest.raises(ValueError, match="shrank"):
        delta.read()


def test_the_snapshot_reads_every_page_and_leaves_out_what_drifts():
    pages = {
        "/nodes/a/accounts": {"items": [{"username": "one", "lastUse": 1}], "nextPageToken": "2"},
        "/nodes/a/accounts?pageToken=2": {"items": [{"username": "two", "role": "user"}]},
        "/nodes/a/forge": {"enabled": False, "role": "primary"},
        # As the API's RemovedAccount has it: a name, no user name and no role.
        "/nodes/a/removed-accounts": {
            "items": [
                {"id": "u9", "name": "gone", "removedAt": 1, "keptUntil": 2, "hasChat": False}
            ]
        },
        "/nodes/a/membership": {"items": [{"id": "a", "name": "askconf-a", "state": "up"}]},
    }
    state = snapshot(lambda path: pages.get(path, {"items": []}), "a")
    assert sorted(state["users"]) == ["one", "two"]
    assert "lastUse" not in state["users"]["one"]
    assert state["nodes"] == {"askconf-a": {"id": "a", "role": None}}
    assert state["forge"] == {"service": "off", "role": "primary"}
    assert state["removed_users"] == {"gone": {"id": "u9", "hasChat": False}}
    with pytest.raises(KeyError):
        snapshot(lambda path: {"error": "denied"}, "a")


def test_the_proxy_records_the_request_and_passes_the_stream_on(tmp_path):
    class Model(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.end_headers()

        def do_POST(self):
            self.rfile.read(int(self.headers["content-length"]))
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.end_headers()
            self.wfile.write(b"data: one\n\ndata: two\n\n")

    model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    proxy = RecordingProxy(f"http://127.0.0.1:{model.server_address[1]}", tmp_path / "seen.jsonl")
    try:
        request = urllib.request.Request(f"{proxy.url}/v1/responses", data=b'{"input":"canary-1"}')
        with urllib.request.urlopen(request, timeout=10) as answer:
            assert answer.read() == b"data: one\n\ndata: two\n\n"
            assert answer.headers["content-type"] == "text/event-stream"
        with urllib.request.urlopen(f"{proxy.url}/v1/models?key=canary-2", timeout=10):
            pass
        assert "canary-1" in proxy.text()
        assert "canary-2" in proxy.text()
    finally:
        proxy.close()
        model.shutdown()
        model.server_close()


def test_the_seeded_home_is_a_primary_node_under_this_hosts_name(tmp_path):
    home = tmp_path / "home"
    home.mkdir()
    seed(home)
    config = home / ".config" / "dreamference"
    node = (config / "node-id").read_text(encoding="utf-8").strip()
    assert str(uuid.UUID(node)) == node
    advertised = json.loads((config / "node-advertise.json").read_text(encoding="utf-8"))
    assert advertised == {"name": socket.gethostname(), "auth": "primary", "advertise": True}


def test_the_seeded_node_may_serve_its_web_ui_to_the_network(tmp_path):
    """The rig serves with `ragon web serve --lan`, which refuses any node not advertised."""
    home = tmp_path / "home"
    home.mkdir()
    seed(home)
    path = home / ".config" / "dreamference" / "node-advertise.json"
    advertised = json.loads(path.read_text(encoding="utf-8"))
    # The rule of `advertised_web` in ragon-rs/web/src/cli.rs.
    assert advertised.get("advertise") is True
    assert advertised.get("web") is not False


def test_the_proxy_keeps_the_nodes_token_to_itself(tmp_path):
    seen = []

    class Gate(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            seen.append(self.headers.get("authorization"))
            self.send_response(200)
            self.end_headers()

    gate = ThreadingHTTPServer(("127.0.0.1", 0), Gate)
    threading.Thread(target=gate.serve_forever, daemon=True).start()
    proxy = RecordingProxy(f"http://127.0.0.1:{gate.server_port}", tmp_path / "model.jsonl")
    try:
        asked = urllib.request.Request(
            f"{proxy.url}/v1/models", headers={"authorization": "Bearer tok"}
        )
        urllib.request.urlopen(asked, timeout=10).close()
    finally:
        proxy.close()
        gate.shutdown()
        gate.server_close()
    assert seen == [None]
