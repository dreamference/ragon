"""`node remove`: detach and detach-and-wipe both revoke keys and certificates (RQ-44.1, RQ-44.2)."""

import json
import subprocess
from pathlib import Path

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.node import node_pairing
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_remove import DATA_FOLDERS, NodeRemove
from dreamference.node.service_key import KEY_NAME

NODE_ID = "0a1b2c3d-0000-4000-8000-00000000abcd"


class FakeStore:
    """An account store that records the keys revoked."""

    def __init__(self, live: bool = True) -> None:
        self.live = live
        self.revoked: list[tuple[str, str]] = []

    def service_name(self, node_id: str) -> str:
        return "ragon-node-" + node_id[:8]

    def revoke_key(self, name: str, key_name: str) -> None:
        if not self.live:
            raise AccountsError("no such key")
        self.revoked.append((name, key_name))


@pytest.fixture
def paired(monkeypatch):
    """A paired node in the test's home, the transport mocked; returns the requests sent."""
    record = {"node": NODE_ID, "name": "spark-2", "user": "u", "address": "10.0.0.2"}
    path = NodePairing.record_path(NODE_ID)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(record))
    NodePairing.known_hosts().write_text("ragon-node-x ssh-ed25519 AAAA\n")
    requests: list[str] = []

    def run(cls, rec, request, **kw):
        requests.append(request)
        return subprocess.CompletedProcess([], 0, "", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    monkeypatch.setattr(
        node_pairing.subprocess,
        "run",
        lambda *a, **k: subprocess.CompletedProcess([], 0, "", ""),
    )
    return requests


def _issue_certificate(node_id: str) -> list[Path]:
    from dreamference.remote.remote_settings import RemoteSettings

    folder = RemoteSettings.path("certs")
    folder.mkdir(parents=True, exist_ok=True)
    files = [folder / f"node-{node_id}{s}" for s in (".crt", ".key")]
    for file in files:
        file.write_text("x")
    return files


def test_detach_revokes_keys_and_certificates_and_keeps_data(paired):
    store = FakeStore()
    certificates = _issue_certificate(NODE_ID)
    kept = Path("~/.ragon").expanduser()
    kept.mkdir()
    result = NodeRemove.remove("spark-2", wipe=False, store=store)
    assert result["removed"] and not result["wiped"]
    assert result["revoked"] == ["pairing", "host-key", "service-key", "certificates"]
    assert store.revoked == [("ragon-node-0a1b2c3d", KEY_NAME)]
    assert paired == ["unpair"]
    assert NodePairing.paired() == []
    assert not any(file.exists() for file in certificates)
    assert kept.exists()


def test_wipe_revokes_too_and_asks_the_node_to_wipe(paired):
    store = FakeStore()
    certificates = _issue_certificate(NODE_ID)
    result = NodeRemove.remove("spark-2", wipe=True, store=store)
    assert result["removed"] and result["wiped"]
    assert {"pairing", "host-key", "service-key", "certificates"} <= set(result["revoked"])
    assert paired[0] == "wipe"
    assert store.revoked and NodePairing.paired() == []
    assert not any(file.exists() for file in certificates)


def test_a_wipe_the_node_does_not_confirm_is_reported(paired, monkeypatch):
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, rec, request, **kw: subprocess.CompletedProcess([], 1, "", "")),
    )
    result = NodeRemove.remove("spark-2", wipe=True)
    assert result["removed"] and not result["wiped"]
    assert "may remain" in result["message"]
    assert NodePairing.paired() == []


def test_an_unknown_node_removes_nothing(paired):
    result = NodeRemove.remove("nope", wipe=True, store=FakeStore())
    assert not result["removed"] and result["revoked"] == []
    assert paired == []


def test_a_key_already_revoked_is_not_listed(paired):
    result = NodeRemove.remove("spark-2", store=FakeStore(live=False))
    assert "service-key" not in result["revoked"]


def test_wipe_here_leaves_no_ragon_data_in_the_mocked_home(tmp_path):
    for folder in DATA_FOLDERS:
        target = tmp_path / folder.removeprefix("~/")
        (target / "sub").mkdir(parents=True)
        (target / "sub" / "f").write_text("x")
    other = tmp_path / "Documents"
    other.mkdir()
    assert NodeRemove.wipe_here(tmp_path) is True
    for folder in DATA_FOLDERS:
        assert not (tmp_path / folder.removeprefix("~/")).exists()
    assert other.exists()


def test_the_node_routes_the_wipe_operation(tmp_path, monkeypatch):
    from dreamference.node.node_serve import NodeServe

    calls = []
    monkeypatch.setattr(NodeServe, "unauthorize", classmethod(lambda cls, tag: calls.append(tag)))
    monkeypatch.setattr(NodeRemove, "wipe_here", classmethod(lambda cls, home=None: True))
    assert NodeServe.node_operation("wipe", [], "tag1") == 0
    assert calls == ["tag1"]
    assert NodeServe.node_operation("wipe", ["x"], "tag1") is None
