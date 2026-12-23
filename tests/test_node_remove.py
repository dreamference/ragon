"""`node remove`: detach and detach-and-wipe both revoke keys and certificates (RQ-44.1, RQ-44.2)."""

import base64
import json
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node import node_pairing
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_remove import NodeRemove
from dreamference.node.node_serve import WIPED, NodeServe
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


def _installed(monkeypatch) -> tuple[Path, Path, str]:
    """Data, a paired key and the program of this box; the key file, the program and the token."""
    install = Path.home() / ".local/share/dreamference"
    program = install / "venv/bin/ragon-admin"
    program.parent.mkdir(parents=True)
    program.touch()
    (install / "fixture").touch()
    monkeypatch.setattr(sys, "prefix", str(install / "venv"))
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    line = NodePairing.authorized_line("ssh-ed25519 AAAAdeparting fixture", f"serve --key {TAG}")
    auth.write_text(line + "\n")
    return auth, program, NodeServe.issue_wipe_token(TAG)


def test_a_wipe_whose_data_could_not_be_deleted_can_be_asked_again(monkeypatch, capsys):
    """#1317: the key was gone after the first try, so the node could not be asked again."""
    auth, program, token = _installed(monkeypatch)
    remove_all, data = shutil.rmtree, Path.home() / ".local/share/dreamference/engine"
    data.mkdir()
    (data / "weights").touch()

    def refused(path, *args, **options):
        if not data.is_relative_to(path):
            remove_all(path, *args, **options)

    with monkeypatch.context() as context:
        context.setattr(shutil, "rmtree", refused)
        assert _wipe(token, TAG) == 1
    assert "not wiped" in capsys.readouterr().out and data.is_dir()
    assert TAG in auth.read_text() and program.is_file()
    assert NodeServe.consume_wipe_token(TAG, token, spend=False)

    assert _wipe(token, TAG) == 0
    assert auth.read_text() == "" and not program.exists() and not data.exists()
    assert not NodeServe.consume_wipe_token(TAG, token, spend=False)


def test_a_wipe_names_the_program_that_the_system_does_not_let_it_delete(monkeypatch, capsys):
    """Windows deletes no running program. The data and the key are gone, so the node is wiped."""
    auth, program, token = _installed(monkeypatch)
    remove_all = shutil.rmtree

    def running(path, *args, **options):
        if not program.is_relative_to(path):
            remove_all(path, *args, **options)

    monkeypatch.setattr(shutil, "rmtree", running)
    assert _wipe(token, TAG) == 0
    out = capsys.readouterr().out
    assert WIPED in out and "delete by hand on it" in out and "dreamference" in out
    assert auth.read_text() == "" and program.is_file()
    assert not NodeServe.consume_wipe_token(TAG, token, spend=False)


def test_a_wipe_says_what_is_left_to_delete_by_hand_on_the_node(paired, store, monkeypatch, capsys):
    said = subprocess.CompletedProcess([], 0, "wiped; delete by hand on it: C:/ragon\n", "")
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: said)
    assert NodeRemove.remove("spark-2", store, wipe=True)["wiped"]
    assert "delete by hand on it: C:/ragon" in capsys.readouterr().err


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
    assert "`ragon-admin node remove spark-2 --local-only`" in result["message"]


def test_retry_revokes_only_the_departing_legacy_key(store, monkeypatch, tmp_path, capsys):
    record = {"node": NODE_ID, "name": "spark-2", "user": "u", "address": "old-address"}
    NodePairing._save(record)
    record_path = NodePairing.record_path(NODE_ID)
    assert "address" not in json.loads(record_path.read_text())
    alias = NodePairing.host_alias(NODE_ID)
    pin_before = f"{alias} ssh-ed25519 AAAAfixture\n"
    NodePairing.known_hosts().write_text(pin_before)
    monkeypatch.setattr(NodePairing, "_resolved", {})
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(lambda cls: [{**record, "address": "discovered-address"}]),
    )
    requests = []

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

    def send(argv, **kwargs):
        if argv[0] == "ssh-keygen":
            assert argv == ["ssh-keygen", "-q", "-R", alias, "-f", str(NodePairing.known_hosts())]
            NodePairing.known_hosts().write_text("")
            return subprocess.CompletedProcess(argv, 0, "", "")
        assert argv[0] == "ssh" and argv[-2:] == ["u@discovered-address", "unpair"]
        assert f"HostKeyAlias={alias}" in argv and "StrictHostKeyChecking=yes" in argv
        assert NodePairing.known_hosts().read_text() == pin_before
        requests.append(argv[-1])
        assert can_authenticate(first)
        code = NodeServe.serve(argv[-1], key_tag=tags[first])
        return subprocess.CompletedProcess(argv, code, "", "")

    monkeypatch.setattr(Path, "replace", replace_once)
    monkeypatch.setattr(node_pairing.subprocess, "run", send)

    partial = NodeRemove.remove("spark-2", store)
    assert not partial["removed"] and partial["failed"] == ["node-key"]
    assert "Retry" in partial["message"]
    assert "Could not update authorized_keys; retry unpair." in capsys.readouterr().err
    assert record_path.is_file() and NodePairing.known_hosts().read_text() == pin_before
    assert can_authenticate(first) and can_authenticate(other)
    assert not _key_live(store)

    done = NodeRemove.remove("spark-2", store)
    assert done["removed"] and done["failed"] == [] and done["unconfirmed"] == []
    assert requests == ["unpair", "unpair"]
    assert not record_path.exists() and NodePairing.known_hosts().read_text() == ""
    assert not can_authenticate(first) and can_authenticate(other)


@pytest.mark.parametrize(("node_answers", "removed"), [(True, True), (False, False)])
def test_detach_closes_the_report_port_before_the_key_goes(
    paired, store, monkeypatch, capsys, node_answers, removed
):
    """A port that may stay open is a warning beside the answer, never a reason to keep a node."""
    code = 0 if node_answers else 255

    def run(cls, rec, request, **kw):
        paired.append(request)
        return subprocess.CompletedProcess([], code, "", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    monkeypatch.setattr(
        NodeCertificate, "withdraw", classmethod(lambda cls, record: bool(paired.append("port")))
    )
    result = NodeRemove.remove("spark-2", store)
    assert paired == ["port", "unpair"]
    assert result["removed"] is removed
    assert NodePairing.record_path(NODE_ID).exists() is not removed
    said = capsys.readouterr()
    assert said.out == "", "the answer is data for the web layer"
    assert ("may still keep its report port open" in said.err) is removed
    assert ("in /Library/Application Support/Ragon/node/.local" in said.err) is removed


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


@pytest.mark.parametrize("retry_wipe", [True, False])
def test_retry_after_a_confirmed_wipe_finishes_primary_cleanup(
    paired, store, monkeypatch, retry_wipe
):
    revoke_key = store.revoke_key

    def locked(*args, **kwargs):
        raise sqlite3.OperationalError("database is locked")

    monkeypatch.setattr(store, "revoke_key", locked)
    partial = NodeRemove.remove("spark-2", store, wipe=True)
    assert partial["wiped"] and not partial["removed"]
    assert partial["failed"] == ["service-key"]
    assert NodePairing.record_path(NODE_ID).is_file()
    assert _key_live(store)
    assert paired == [("wipe", "tok\n")]

    monkeypatch.setattr(store, "revoke_key", revoke_key)
    done = NodeRemove.remove("spark-2", store, wipe=retry_wipe)
    assert done["wiped"] and done["removed"]
    assert {"pairing", "host-key", "service-key"} <= set(done["revoked"])
    assert done["unconfirmed"] == []
    assert paired == [("wipe", "tok\n")]  # the secondary already dropped the key
    assert not NodePairing.record_path(NODE_ID).exists()
    assert not _key_live(store)


def test_failed_host_pin_removal_after_wipe_can_be_retried(paired, store, monkeypatch):
    known = NodePairing.known_hosts()
    alias = NodePairing.host_alias(NODE_ID)
    pin = f"{alias} ssh-ed25519 AAAAdeparted\n"
    other_pin = "ragon-node-other ssh-ed25519 AAAAremaining\n"
    known.write_text(pin + other_pin)
    attempts = []

    def remove_pin(argv, **kwargs):
        assert argv == ["ssh-keygen", "-q", "-R", alias, "-f", str(known)]
        attempts.append(argv)
        if len(attempts) == 1:
            return subprocess.CompletedProcess(argv, 1, "", "")
        known.write_text(other_pin)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(node_pairing.subprocess, "run", remove_pin)
    partial = NodeRemove.remove("spark-2", store, wipe=True)
    assert partial["wiped"] and not partial["removed"]
    assert "host-key" not in partial["revoked"]
    assert NodePairing.record_path(NODE_ID).is_file()
    assert known.read_text() == pin + other_pin

    done = NodeRemove.remove("spark-2", store, wipe=True)
    assert done["wiped"] and done["removed"] and "host-key" in done["revoked"]
    assert paired == [("wipe", "tok\n")]
    assert len(attempts) == 2 and known.read_text() == other_pin
    assert not NodePairing.record_path(NODE_ID).exists()


def test_wipe_can_retry_an_interrupted_key_replacement(monkeypatch, capsys):
    install = Path.home() / ".local/share/dreamference"
    install.mkdir(parents=True, exist_ok=True)
    (install / "fixture").touch()
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    departing = NodePairing.authorized_line(
        "ssh-ed25519 AAAAdeparting fixture", f"serve --key {TAG}"
    )
    other = "ssh-ed25519 AAAAother fixture\n"
    auth.write_text(departing + "\n" + other)
    token = NodeServe.issue_wipe_token(TAG)
    replace = Path.replace

    def interrupted(path, target):
        if target == auth:
            raise OSError("receiver key-file replacement interrupted")
        return replace(path, target)

    with monkeypatch.context() as context:
        context.setattr(Path, "replace", interrupted)
        assert _wipe(token, TAG) == 1
    assert "retry wipe" in capsys.readouterr().out
    assert not (install / "fixture").exists()
    assert NodeServe.consume_wipe_token(TAG, token, spend=False)
    assert auth.read_text() == departing + "\n" + other

    assert _wipe(token, TAG) == 0
    assert not install.exists()
    assert not NodeServe.consume_wipe_token(TAG, token, spend=False)
    assert auth.read_text() == other


@pytest.mark.parametrize("secondary", ["lost reply", "decommissioned", "reinstalled"])
def test_local_only_recovers_when_remote_confirmation_is_impossible(
    paired, store, monkeypatch, tmp_path, secondary
):
    """#1211: a default install (no config at all) can finish, and the warning says how."""
    assert not (Path.home() / ".ragon" / "config.toml").exists()
    secondary_keys = tmp_path / "authorized_keys"
    departing = NodePairing.authorized_line(
        "ssh-ed25519 AAAAdeparting fixture", f"serve --key {TAG}"
    )
    other = "ssh-ed25519 AAAAother fixture\n"
    secondary_keys.write_text(departing + "\n" + other if secondary == "lost reply" else other)
    monkeypatch.setattr(NodeServe, "authorized_keys", classmethod(lambda cls: secondary_keys))

    def unreachable(cls, record, request, **kwargs):
        paired.append(request)
        if secondary == "lost reply" and len(paired) == 1:
            assert NodeServe.serve(request, key_tag=TAG) == 0
        return subprocess.CompletedProcess([], 255, "", secondary)

    monkeypatch.setattr(NodePairing, "run", classmethod(unreachable))
    record_path = NodePairing.record_path(NODE_ID)
    known = NodePairing.known_hosts()
    pin = known.read_text()
    pin_commands = []

    def remove_pin(argv, **kwargs):
        pin_commands.append(argv)
        known.write_text("")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(node_pairing.subprocess, "run", remove_pin)
    partial = NodeRemove.remove("spark-2", store)
    assert not partial["removed"] and partial["unconfirmed"] == ["node-key"]
    assert "`ragon-admin node remove spark-2 --local-only`" in partial["message"]
    assert "Clean up on the primary only" in partial["message"]
    assert "authorized_keys" in partial["message"]
    assert record_path.exists() and known.read_text() == pin
    assert secondary_keys.read_text() == other
    assert paired == ["unpair"] and not pin_commands
    again = NodeRemove.remove("spark-2", store)
    assert not again["removed"] and again["unconfirmed"] == ["node-key"]
    assert paired == ["unpair"] * 2 and record_path.exists()

    removed = NodeRemove.remove("spark-2", store, local_only=True)
    assert removed["removed"] and not removed["wiped"] and removed["failed"] == []
    assert "pairing" not in removed["revoked"] and "host-key" in removed["revoked"]
    assert removed["unconfirmed"] == ["node-key"] and "unconfirmed" in removed["message"]
    assert not record_path.exists() and known.read_text() == ""
    assert paired == ["unpair"] * 2 and len(pin_commands) == 1
    assert secondary_keys.read_text() == other and not _key_live(store)


@pytest.mark.parametrize("entry", ["cli", "admin"])
@pytest.mark.parametrize("setting", [None, "false"])
def test_local_only_works_from_every_operator_entry(
    paired, store, monkeypatch, capsys, entry, setting
):
    """#1211: the choice is the operator's; no setting, present or left over, can refuse it."""
    from dreamference.accounts import accounts_store
    from dreamference.admin.runner import AdminRunner
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.setattr(accounts_store, "AccountsStore", lambda: store)
    config = Path.home() / ".ragon" / "config.toml"
    if setting is not None:
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text(f"[features]\nnode_remove_local_only = {setting}\n", encoding="utf-8")
    with pytest.raises(SystemExit) as exited:
        if entry == "admin":
            assert AdminRunner.wired("node.remove")
            namespace = AdminRunner.build_namespace(
                "node.remove", {"name": "spark-2", "localOnly": True}
            )
            AdminRunner._call_command(namespace)
        else:
            DreamferenceCLIController.run_cli(["node", "remove", "spark-2", "--local-only"])
    assert exited.value.code == 0
    assert "Remote key removal is unconfirmed" in capsys.readouterr().out
    assert paired == [] and not NodePairing.record_path(NODE_ID).exists()
    assert not _key_live(store)


@pytest.mark.skipif(not shutil.which("ssh-keygen"), reason="needs ssh-keygen")
def test_a_reinstalled_machine_pairs_again_after_the_command_the_refusal_names(
    store, monkeypatch, capsys
):
    """#1211: the refusal's own command, run as printed, clears the old pin on a default install."""
    # The first is loaded before the store is replaced: it names the class in its annotations.
    from dreamference.accounts import accounts_enterprise_admin, accounts_store  # noqa: F401
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    old, new = (
        "ssh-ed25519 "
        + base64.b64encode(b"\0\0\0\x0bssh-ed25519\0\0\0 " + bytes([n]) * 32).decode()
        for n in (1, 2)
    )
    monkeypatch.setattr(accounts_store, "AccountsStore", lambda: store)
    NodePairing._save({"node": NODE_ID, "name": "spark-2", "user": "u", "address": "10.0.0.2"})
    assert NodePairing.pin_host_keys(NODE_ID, [old])
    assert not NodePairing.pin_host_keys(NODE_ID, [new])
    command = re.search(r"`ragon-admin (node remove [^`]+)`", capsys.readouterr().out)
    assert command is not None
    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(shlex.split(command[1]))
    assert exited.value.code == 0
    assert not NodePairing.record_path(NODE_ID).exists()
    assert NodePairing.pin_host_keys(NODE_ID, [new])


def test_local_only_cannot_be_combined_with_wipe(paired, store, monkeypatch, capsys):
    from dreamference.accounts import accounts_store
    from dreamference.admin.runner import AdminRunner
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    with pytest.raises(SystemExit) as cli:
        DreamferenceCLIController.run_cli(["node", "remove", "spark-2", "--local-only", "--wipe"])
    assert cli.value.code == 2
    monkeypatch.setattr(accounts_store, "AccountsStore", lambda: store)
    namespace = AdminRunner.build_namespace(
        "node.remove", {"name": "spark-2", "localOnly": True, "wipe": True}
    )
    with pytest.raises(SystemExit) as admin:
        AdminRunner._call_command(namespace)
    assert admin.value.code == 1
    assert "Choose either wipe or local-only cleanup." in capsys.readouterr().out
    assert paired == [] and _key_live(store)
    assert NodePairing.record_path(NODE_ID).exists()
