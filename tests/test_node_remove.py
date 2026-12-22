"""`node remove`: detach and detach-and-wipe both revoke keys and certificates (RQ-44.1, RQ-44.2)."""

import json
import sqlite3
import subprocess
from pathlib import Path

import pytest

from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node import node_pairing
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_remove import NodeRemove
from dreamference.node.node_serve import NodeServe
from dreamference.node.service_key import KEY_NAME

NODE_ID = "0a1b2c3d-0000-4000-8000-00000000abcd"
TAG = "0123456789abcdef"
# Listed here, not taken from the code under test: what a wipe must leave nothing of.
RAGON_PATHS = (
    ".config/dreamference",
    ".local/share/dreamference",
    ".local/state/dreamference",
    ".cache/dreamference",
    ".ragon",
    ".ssh/ragon-node_ed25519",
    ".ssh/ragon-node_ed25519.pub",
)


@pytest.fixture
def store(tmp_path):
    """A real account store with the node's service account and live key."""
    accounts = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)
    name = accounts.ensure_service_account(NODE_ID)["username"]
    accounts.mint_key(name, KEY_NAME)
    accounts.put_forgejo_client(
        NODE_ID, AccountsForgejoClient("ragon-forgejo-" + NODE_ID, "h", ("http://x/cb",))
    )
    return accounts


def _key_live(accounts: AccountsStore) -> bool:
    row = accounts.db.execute(
        "SELECT count(*) AS n FROM keys WHERE revoked IS NULL AND key_name = ?", (KEY_NAME,)
    ).fetchone()
    return bool(row["n"])


@pytest.fixture
def paired(monkeypatch):
    """A paired node (with a wipe token) in the test's home, the transport mocked; returns the requests."""
    record = {
        "node": NODE_ID,
        "name": "spark-2",
        "user": "u",
        "address": "10.0.0.2",
        "wipe_token": "tok",
    }
    path = NodePairing.record_path(NODE_ID)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(record), encoding="utf-8")
    NodePairing.known_hosts().write_text("ragon-node-x ssh-ed25519 AAAA\n", encoding="utf-8")
    requests: list[str] = []

    def run(cls, rec, request, **kw):
        requests.append(request if not kw.get("input_text") else (request, kw["input_text"]))
        return subprocess.CompletedProcess([], 0, "", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    monkeypatch.setattr(
        node_pairing.subprocess, "run", lambda *a, **k: subprocess.CompletedProcess([], 0, "", "")
    )
    return requests


def _issue_certificate(node_id: str) -> list[Path]:
    from dreamference.remote.remote_settings import RemoteSettings

    folder = RemoteSettings.path("certs")
    folder.mkdir(parents=True, exist_ok=True)
    files = [folder / f"node-{node_id}{s}" for s in (".crt", ".key")]
    for file in files:
        file.write_text("x", encoding="utf-8")
    return files


def test_detach_revokes_keys_and_certificates_and_keeps_data(paired, store, capsys):
    certificates = _issue_certificate(NODE_ID)
    kept = Path("~/.ragon").expanduser()
    kept.mkdir()
    result = NodeRemove.remove("spark-2", store, wipe=False)
    assert result["removed"] and not result["wiped"] and result["failed"] == []
    assert result["revoked"] == [
        "pairing",
        "host-key",
        "service-key",
        "forgejo-client",
        "certificates",
    ]
    assert not _key_live(store)
    assert store.forgejo_client("ragon-forgejo-" + NODE_ID) is None
    assert paired == ["unpair"]
    assert NodePairing.paired() == []
    assert not any(file.exists() for file in certificates)
    assert kept.exists()
    assert capsys.readouterr().out == ""  # the answer is data for the web layer, not printed


def test_detach_removes_automation_pairings_by_node_id(paired, store, monkeypatch, tmp_path):
    codex_home = tmp_path / "custom-ragon-home"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    owners = codex_home / "web" / "owners"
    owners.mkdir(parents=True, mode=0o700)
    alias = owners / "member%20alias.json"
    alias.write_text(json.dumps({"owner": "member alias", "node_id": NODE_ID}), encoding="utf-8")
    canonical = owners / f"{NODE_ID}.json"
    canonical.write_text(json.dumps({"owner": NODE_ID}), encoding="utf-8")
    unrelated = owners / "other.json"
    unrelated.write_text(
        json.dumps({"owner": "other", "node_id": "0a1b2c3d-0000-4000-8000-00000000abce"}),
        encoding="utf-8",
    )
    malformed = owners / "invalid.json"
    malformed.write_text("not JSON", encoding="utf-8")

    result = NodeRemove.remove("spark-2", store)

    assert result["removed"] and "automation-owner-pairing" in result["revoked"]
    assert set(owners.iterdir()) == {unrelated, malformed}


def test_detach_keeps_fleet_record_when_automation_cleanup_fails(paired, store, monkeypatch):
    monkeypatch.delenv("CODEX_HOME", raising=False)
    web = Path("~/.ragon/web").expanduser()
    web.mkdir(parents=True)
    (web / "owners").write_text("not a directory", encoding="utf-8")

    result = NodeRemove.remove("spark-2", store)

    assert not result["removed"] and result["failed"] == ["automation-owner-pairing"]
    assert NodePairing.record_path(NODE_ID).is_file()
    assert paired == []


def test_wipe_revokes_too_and_sends_the_token_and_skips_unpair(paired, store):
    certificates = _issue_certificate(NODE_ID)
    result = NodeRemove.remove("spark-2", store, wipe=True)
    assert result["removed"] and result["wiped"]
    assert {"pairing", "host-key", "service-key", "forgejo-client", "certificates"} <= set(
        result["revoked"]
    )
    assert paired == [("wipe", "tok\n")]  # the token is not in the request string
    assert not _key_live(store) and NodePairing.paired() == []
    assert not any(file.exists() for file in certificates)


def test_a_wipe_the_node_does_not_confirm_keeps_the_record_to_retry(paired, store, monkeypatch):
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, rec, request, **kw: subprocess.CompletedProcess([], 1, "", "")),
    )
    result = NodeRemove.remove("spark-2", store, wipe=True)
    assert not result["removed"] and not result["wiped"]
    assert len(NodePairing.paired()) == 1
    assert _key_live(store)


def test_a_wipe_without_a_token_asks_nothing_of_the_node(paired, store):
    record = NodePairing.find("spark-2", browse=False)
    record.pop("wipe_token")
    NodePairing._save(record)
    result = NodeRemove.remove("spark-2", store, wipe=True)
    assert not result["removed"] and "pair it again" in result["message"]
    assert paired == [] and _key_live(store)


def test_an_unknown_node_removes_nothing(paired, store):
    result = NodeRemove.remove("nope", store, wipe=True)
    assert not result["removed"] and result["revoked"] == []
    assert paired == []


def test_a_key_already_revoked_is_not_listed(paired, store):
    name = store.service_name(NODE_ID)
    store.revoke_key(name, KEY_NAME)
    result = NodeRemove.remove("spark-2", store)
    assert result["removed"] and "service-key" not in result["revoked"]


def test_a_store_failure_keeps_the_record_and_is_reported(paired, store, monkeypatch):
    def broken(*a, **k):
        raise sqlite3.OperationalError("locked")

    monkeypatch.setattr(store, "revoke_key", broken)
    result = NodeRemove.remove("spark-2", store)
    assert not result["removed"] and result["failed"] == ["service-key"]
    assert len(NodePairing.paired()) == 1


def test_wipe_here_leaves_no_ragon_data_in_the_mocked_home(tmp_path):
    for folder in RAGON_PATHS:
        target = tmp_path / folder
        target.parent.mkdir(parents=True, exist_ok=True)
        if folder.endswith(("ed25519", ".pub")):
            target.write_text("k", encoding="utf-8")
        else:
            (target / "sub").mkdir(parents=True)
            (target / "sub" / "f").write_text("x", encoding="utf-8")
    other = tmp_path / "Documents"
    other.mkdir()
    assert NodeRemove.wipe_here(tmp_path) is True
    for folder in RAGON_PATHS:
        assert not (tmp_path / folder).exists()
    assert other.exists()


def _wipe(token, tag):
    import io
    import sys

    real, sys.stdin = sys.stdin, io.StringIO(token + "\n")
    try:
        return NodeServe.node_operation("wipe", [], tag)
    finally:
        sys.stdin = real


def test_the_wipe_verb_needs_the_token_issued_to_that_key(monkeypatch):
    wiped = []
    monkeypatch.setattr(
        NodeRemove, "wipe_here", classmethod(lambda cls, home=None: wiped.append(1) or True)
    )
    token = NodeServe.issue_wipe_token(TAG)
    assert _wipe("wrong", TAG) == 1
    assert _wipe(token, "f" * 16) == 1  # another key
    assert NodeServe.node_operation("wipe", [token], TAG) is None  # never from the arguments
    assert wiped == []
    assert _wipe(token, TAG) == 0
    assert wiped == [1]
    assert _wipe(token, TAG) == 1  # spent


def test_a_failed_wipe_keeps_the_key_and_the_token_for_a_retry(monkeypatch):
    unpaired = []
    monkeypatch.setattr(
        NodeServe, "unauthorize", classmethod(lambda cls, tag: unpaired.append(tag))
    )
    monkeypatch.setattr(NodeRemove, "wipe_here", classmethod(lambda cls, home=None: False))
    token = NodeServe.issue_wipe_token(TAG)
    assert _wipe(token, TAG) == 1
    assert unpaired == []
    assert NodeServe.consume_wipe_token(TAG, token, spend=False)


def test_authorize_prints_a_token_the_pairing_keeps(capsys):
    key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA test"
    assert NodeServe.authorize(key)
    out = capsys.readouterr().out
    record: dict = {}
    shown = NodePairing.keep_wipe_token(record, out)
    assert len(record["wipe_token"]) == 48 and "wipe-token" not in shown
    assert NodeServe.consume_wipe_token(NodeServe.key_tag(key), record["wipe_token"], spend=False)


def test_r2_blocking_detach_the_node_did_not_confirm_is_not_reported_revoked(
    paired, store, monkeypatch
):
    """review-adm-A12-r2 node_remove.py:112: the forget warning must reach the answer."""
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, rec, request, **kw: subprocess.CompletedProcess([], 1, "", "")),
    )
    result = NodeRemove.remove("spark-2", store, wipe=False)
    assert not result["removed"] and NodePairing.record_path(NODE_ID).is_file()
    assert "pairing" not in result["revoked"] and result["unconfirmed"] == ["node-key"]
    assert result["failed"] == ["node-key"]
    assert "did not confirm" in result["message"] and "authorized_keys" in result["message"]


def test_retry_revokes_only_the_departing_legacy_key(paired, store, monkeypatch, tmp_path, capsys):
    record_path = NodePairing.record_path(NODE_ID)
    record = json.loads(record_path.read_text())
    del record["wipe_token"]
    record_path.write_text(json.dumps(record))
    pin_before = NodePairing.known_hosts().read_text()

    first = "ssh-ed25519 AAAAfirst departed"
    other = "ssh-ed25519 AAAAother remaining"
    secondary_home = tmp_path / "secondary"
    secondary_home.mkdir()
    authorized_keys = secondary_home / "authorized_keys"
    tags = {key: NodeServe.key_tag(key) for key in (first, other)}
    authorized_keys.write_text(
        "\n".join(
            NodePairing.authorized_line(key, f"ragon-admin node serve-job --key {tag}")
            for key, tag in tags.items()
        )
        + "\n"
    )
    monkeypatch.setattr(NodeServe, "authorized_keys", classmethod(lambda cls: authorized_keys))

    replace = Path.replace
    interrupt = True

    def replace_once(path, target):
        nonlocal interrupt
        if target == authorized_keys and interrupt:
            interrupt = False
            raise OSError("receiver key-file replacement interrupted")
        return replace(path, target)

    def can_authenticate(key):
        return key.split()[1] in {
            line.split()[-2] for line in authorized_keys.read_text().splitlines()
        }

    def send(cls, record, request, **kwargs):
        assert record["node"] == NODE_ID and request == "unpair"
        assert NodePairing.known_hosts().read_text() == pin_before
        paired.append(request)
        assert can_authenticate(first)
        code = NodeServe.serve(request, key_tag=tags[first])
        return subprocess.CompletedProcess([], code, "", "")

    monkeypatch.setattr(Path, "replace", replace_once)
    monkeypatch.setattr(NodePairing, "run", classmethod(send))

    partial = NodeRemove.remove("spark-2", store)
    assert not partial["removed"] and partial["failed"] == ["node-key"]
    assert "Retry" in partial["message"]
    assert "Could not update authorized_keys; retry unpair." in capsys.readouterr().err
    assert record_path.is_file() and NodePairing.known_hosts().read_text() == pin_before
    assert can_authenticate(first) and can_authenticate(other)
    assert not _key_live(store)

    done = NodeRemove.remove("spark-2", store)
    assert done["removed"] and done["failed"] == [] and done["unconfirmed"] == []
    assert paired == ["unpair", "unpair"]
    assert not record_path.exists()
    assert not can_authenticate(first) and can_authenticate(other)


def test_retry_after_confirmed_unpair_finishes_local_cleanup_without_ssh(
    paired, store, monkeypatch
):
    codes = iter([1, 0])
    pin_commands = []

    def remove_pin(argv, **kwargs):
        pin_commands.append(argv)
        return subprocess.CompletedProcess([], next(codes), "", "")

    monkeypatch.setattr(node_pairing.subprocess, "run", remove_pin)
    incomplete = NodeRemove.remove("spark-2", store)
    assert not incomplete["removed"] and incomplete["failed"] == ["pairing"]
    assert "retry removal" in incomplete["message"]
    assert NodePairing.record_path(NODE_ID).is_file()

    done = NodeRemove.remove("spark-2", store)
    assert done["removed"] and done["failed"] == []
    assert not NodePairing.record_path(NODE_ID).exists()
    assert paired == ["unpair"]
    assert len(pin_commands) == 2


def test_r2_blocking_the_wipe_token_is_never_in_the_request_string(paired, store):
    """review-adm-A12-r2 node_remove.py:91: secrets travel on stdin (spec 10.5)."""
    NodeRemove.remove("spark-2", store, wipe=True)
    assert paired == [("wipe", "tok\n")] and "tok" not in paired[0][0]
