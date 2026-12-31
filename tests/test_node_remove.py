"""`node remove`: detach and detach-and-wipe both revoke keys and certificates (RQ-44.1, RQ-44.2)."""

import base64
import json
import os
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

import pytest

from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.node import node_pairing, node_remove
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_pool_check import NodePoolCheck
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_remove import NodeRemove
from dreamference.node.node_serve import REFUSAL, NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.node.removed_nodes import LIST, NODE, ROW, STEPS, RemovedNodes
from dreamference.node.service_key import KEY_NAME
from dreamference.vllm_server import model_gate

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


@pytest.fixture(autouse=True)
def no_advisor_service(monkeypatch):
    """No Advisor service on this machine: the `subprocess.run` fakes here answer their own commands.

    On Windows, pairing and removal first ask `sc.exe` whether an Advisor stage is registered.
    """
    monkeypatch.setattr(WindowsServiceManager, "exists", lambda self: False)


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


def test_a_wipe_also_ends_the_key_of_another_account(paired, store, monkeypatch):
    """#1756: the wipe is of one account; a key in another one stayed, and the record went."""
    path, send = NodePairing.record_path(NODE_ID), NodePairing.run
    path.write_text(json.dumps({**json.loads(path.read_text()), "other_accounts": {"guest": ""}}))

    def lost(record, request, **options):
        if record["user"] == "guest":
            return subprocess.CompletedProcess([], 255, "", "no route to host")
        return send(record, request, **options)

    monkeypatch.setattr(NodePairing, "run", lost)
    kept = NodeRemove.remove("spark-2", store, wipe=True)
    assert not kept["removed"] and kept["wiped"] and "account guest" in kept["message"]
    monkeypatch.setattr(NodePairing, "run", send)
    assert NodeRemove.remove("spark-2", store, wipe=True)["removed"]
    assert paired[-1] == "unpair" and not path.exists()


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
        NodeRemove,
        "wipe_here",
        classmethod(lambda cls, home=None, keep=(): wiped.append(1) or True),
    )
    token = NodeServe.issue_wipe_token(TAG)
    assert _wipe("wrong", TAG) == 1
    assert _wipe(token, "f" * 16) == 1  # another key
    assert NodeServe.node_operation("wipe", [token], TAG) is None  # never from the arguments
    assert wiped == []
    assert _wipe(token, TAG) == 0
    assert wiped == [1, 1]  # the data, then what a repeat would have needed
    assert _wipe(token, TAG) == 1  # spent


def _installed(monkeypatch) -> tuple[Path, Path, str]:
    """A node with its installed program, a paired key and that key's wipe token."""
    program = Path.home() / ".local/share/dreamference/venv"
    program.mkdir(parents=True, exist_ok=True)
    (program / "ragon-admin").touch()
    monkeypatch.setattr(sys, "prefix", str(program))
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    auth.write_text(
        NodePairing.authorized_line("ssh-ed25519 AAAAdeparting fixture", f"serve-job --key {TAG}")
        + "\n"
    )
    return auth, program / "ragon-admin", NodeServe.issue_wipe_token(TAG)


def _refusing(monkeypatch, context, data: Path) -> None:
    """Has `rmtree` delete nothing that holds `data`."""
    remove_all = shutil.rmtree

    def refused(path, *args, **options):
        if not data.is_relative_to(Path(path).resolve()):
            remove_all(path, *args, **options)

    context.setattr(shutil, "rmtree", refused)


@pytest.mark.parametrize("linked", [False, True])
def test_a_wipe_whose_data_could_not_be_deleted_can_be_asked_again(monkeypatch, capsys, linked):
    """#1317: the key was gone after the first try, so the node could not be asked again."""
    config = Path.home() / ".config/dreamference"
    if linked:
        elsewhere = Path.home() / "disk/dreamference"
        elsewhere.mkdir(parents=True)
        config.parent.mkdir(parents=True, exist_ok=True)
        shutil.rmtree(config, ignore_errors=True)
        config.symlink_to(elsewhere)
    auth, program, token = _installed(monkeypatch)
    data = Path.home() / ".local/share/dreamference/engine"
    data.mkdir()
    (data / "weights").touch()

    with monkeypatch.context() as context:
        _refusing(monkeypatch, context, data.resolve())
        assert _wipe(token, TAG) == 1
    assert "not wiped" in capsys.readouterr().out and data.is_dir()
    assert TAG in auth.read_text() and program.is_file()
    assert NodeServe.consume_wipe_token(TAG, token, spend=False)

    assert _wipe(token, TAG) == 0
    assert auth.read_text() == "" and not program.exists() and not data.exists()
    assert not os.path.lexists(config)
    assert not NodeServe.consume_wipe_token(TAG, token, spend=False)


def _linked(folder: str, to: str) -> tuple[Path, Path]:
    """Makes a data folder a link to a folder with somebody's data in it."""
    link, real = Path.home() / folder, Path.home() / to
    real.mkdir(parents=True, exist_ok=True)
    (real / "settings").write_text("mine")
    link.parent.mkdir(parents=True, exist_ok=True)
    shutil.rmtree(link, ignore_errors=True)
    link.symlink_to(real)
    return link, real


@pytest.mark.parametrize("to", ["disk/dreamference", "disk/.dreamference"])
@pytest.mark.parametrize("folder", [".config/dreamference", ".cache/dreamference"])
def test_a_wipe_deletes_what_a_linked_data_folder_leads_to(monkeypatch, capsys, folder, to):
    """#1317: the link was deleted and the answer said "wiped", with all of the data still there."""
    link, real = _linked(folder, to)
    auth, _, token = _installed(monkeypatch)
    assert _wipe(token, TAG) == 0
    assert capsys.readouterr().out == "wiped\n"
    assert not real.exists() and not os.path.lexists(link)
    assert real.parent.is_dir() and auth.read_text() == ""


def test_a_wipe_deletes_two_data_folders_that_lead_to_one_place(monkeypatch):
    one, real = _linked(".config/dreamference", "disk/dreamference")
    other, inner = _linked(".cache/dreamference", "disk/dreamference/caches")
    third, _ = _linked(".local/state/dreamference", "disk/dreamference")
    _, _, token = _installed(monkeypatch)
    assert _wipe(token, TAG) == 0
    assert not real.exists() and not inner.exists()
    assert not any(os.path.lexists(link) for link in (one, other, third))


NOT_OWN = ["another name", "a git work tree", "holds the home", "another account's", "disk away"]


@pytest.mark.parametrize("folder", [".config/dreamference", ".cache/dreamference"])
@pytest.mark.parametrize("why", NOT_OWN)
def test_a_wipe_names_a_linked_data_folder_that_is_not_ragons_own(monkeypatch, capsys, why, folder):
    """#1317: it is left as it is, the answer is not "wiped", and the wipe can be asked again."""
    if why == "disk away" and folder.startswith(".config"):
        pytest.skip("the wipe token lies there")
    link, real = _linked(folder, "all/mine" if why == "another name" else "all/dreamference")
    if why == "a git work tree":
        (real.parent / ".git").mkdir()
    elif why == "holds the home":
        real = Path.home()
        monkeypatch.setattr(
            node_remove, "DATA_FOLDERS", (*node_remove.DATA_FOLDERS, f"~/x/{real.name}")
        )
        link = real / "x" / real.name
        link.parent.mkdir()
        link.symlink_to(real)
    auth, program, token = _installed(monkeypatch)
    if why == "disk away":
        real.rename(real.with_name("away"))
    with monkeypatch.context() as context:
        if why == "another account's":
            another = os.getuid() + 1
            context.setattr(os, "getuid", lambda: another)
        assert _wipe(token, TAG) == 1
    out = capsys.readouterr().out
    assert out.startswith("not wiped: ") and f"{link} leads to {real}" in out
    if why == "disk away":
        real.with_name("away").rename(real)
    assert (Path.home() / "all").is_dir() and link.is_symlink()
    if why != "holds the home":
        assert (real / "settings").read_text() == "mine"
    assert TAG in auth.read_text() and program.is_file()

    link.unlink()  # what the answer asks for
    if folder.startswith(".config"):
        return  # the token went with it
    assert _wipe(token, TAG) == 0
    assert auth.read_text() == ""


def test_a_wipe_names_what_links_inside_the_data_folders_lead_to(monkeypatch, capsys):
    auth, program, token = _installed(monkeypatch)
    mine = Path.home() / "models"
    mine.mkdir()
    (mine / "weights").touch()
    data = Path.home() / ".cache/dreamference/hub"
    data.mkdir(parents=True)
    (data / "outside").symlink_to(mine)
    (data / "system").symlink_to("/usr")
    (data / "inside").symlink_to(program)
    (data / "stale").symlink_to(mine / "gone")
    assert _wipe(token, TAG) == 0
    assert capsys.readouterr().out == f"wiped; left, for links led to it: {mine}\n"
    assert (mine / "weights").exists() and not data.exists() and auth.read_text() == ""


@pytest.mark.parametrize("code", [0, 1])
def test_the_primary_shows_what_a_wiped_node_says_is_left(paired, monkeypatch, capsys, code):
    long = ", ".join(f"/home/user/.cache/dreamference/hub/weights-{n}" for n in range(10))
    said = f"{'wiped' if code == 0 else 'not wiped'}; left: {long}, /mnt/models"
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda *_, **__: subprocess.CompletedProcess([], code, said + "\n", "")),
    )
    record = {"node": "a" * 32, "name": "spark-2", "wipe_token": "t"}
    answer = NodeRemove._confirm_wipe(record, "spark-2")
    shown = answer["message"] if code else capsys.readouterr().err
    assert "/mnt/models" in shown


@pytest.mark.skipif(not hasattr(os, "getuid") or os.getuid() == 0, reason="root reads it all")
@pytest.mark.parametrize("closed", [".cache", ".cache/dreamference", ".cache/dreamference/hub"])
def test_a_wipe_names_data_in_a_folder_it_cannot_look_into(monkeypatch, capsys, closed):
    """#1451: the data below a closed folder was taken for deleted, and the answer was "wiped"."""
    auth, program, token = _installed(monkeypatch)
    data = Path.home() / ".cache/dreamference/hub/weights"
    data.parent.mkdir(parents=True)
    data.touch()
    other = Path.home() / ".ragon/sessions"
    other.mkdir(parents=True)
    folder = Path.home() / closed
    folder.chmod(0)
    try:
        assert _wipe(token, TAG) == 1
    finally:
        folder.chmod(0o700)
    named = folder / "dreamference" if closed == ".cache" else folder
    assert capsys.readouterr().out == f"not wiped: could not delete {named}; retry wipe\n"
    assert data.is_file() and not other.exists()  # one refusal does not stop the rest
    assert TAG in auth.read_text() and program.is_file()
    assert _wipe(token, TAG) == 0
    assert not data.exists() and auth.read_text() == ""


@pytest.mark.parametrize("linked", [False, True])
def test_a_wipe_sees_data_that_was_made_again_meanwhile(monkeypatch, capsys, linked):
    """#1452: a folder that was written again after its turn counted as deleted."""
    if linked:
        _linked(".config/dreamference", "disk/dreamference")
    auth, program, token = _installed(monkeypatch)
    state = Path.home() / ".config/dreamference/saved-state"
    later = Path.home() / ".ragon"
    later.mkdir(exist_ok=True)
    remove_all = shutil.rmtree

    def written_again(path, *args, **options):
        remove_all(path, *args, **options)
        if Path(path) == later:
            state.parent.mkdir(parents=True, exist_ok=True)
            state.touch()

    with monkeypatch.context() as context:
        context.setattr(shutil, "rmtree", written_again)
        assert _wipe(token, TAG) == 1
    real = state.resolve()
    assert real.is_file()
    assert capsys.readouterr().out == f"not wiped: could not delete {real}; retry wipe\n"
    assert TAG in auth.read_text() and program.is_file()
    assert _wipe(token, TAG) == 0
    assert not real.exists() and auth.read_text() == ""


def test_a_wipe_keeps_the_link_to_data_that_it_could_not_delete(monkeypatch, capsys):
    """Without the link, a repeat would not find the data and say "wiped"."""
    link, real = _linked(".cache/dreamference", "disk/dreamference")
    _, _, token = _installed(monkeypatch)
    with monkeypatch.context() as context:
        _refusing(monkeypatch, context, real / "settings")
        assert _wipe(token, TAG) == 1
    assert (
        capsys.readouterr().out == f"not wiped: could not delete {real / 'settings'}; retry wipe\n"
    )
    assert link.is_symlink()
    assert _wipe(token, TAG) == 0
    assert not real.exists() and not os.path.lexists(link)


def test_a_wipe_goes_on_beside_a_file_that_it_cannot_delete(monkeypatch, capsys):
    _, program, token = _installed(monkeypatch)
    data = program.parent.parent
    refused, beside = data / "a-log", data / "b-log"
    refused.touch()
    beside.touch()
    unlink = Path.unlink

    def refusing(path, *args, **options):
        if path == refused:
            raise PermissionError(13, "refused", str(path))
        unlink(path, *args, **options)

    monkeypatch.setattr(Path, "unlink", refusing)
    assert _wipe(token, TAG) == 1
    assert capsys.readouterr().out == f"not wiped: could not delete {refused}; retry wipe\n"
    assert refused.is_file() and not beside.exists() and program.is_file()


@pytest.mark.skipif(not hasattr(os, "getuid") or os.getuid() == 0, reason="root deletes it all")
def test_a_data_folder_that_stays_empty_is_wiped(monkeypatch, capsys):
    """The root of a disk, or a folder in one that is not the account's, cannot go itself."""
    _, _, token = _installed(monkeypatch)
    data = Path.home() / ".cache/dreamference"
    data.mkdir(parents=True)
    (data / "weights").touch()
    data.parent.chmod(0o500)
    try:
        assert _wipe(token, TAG) == 0
    finally:
        data.parent.chmod(0o700)
    assert capsys.readouterr().out == "wiped\n"
    assert list(data.iterdir()) == []


def test_a_wipe_names_a_few_of_many_files_that_are_left(monkeypatch, capsys):
    _, _, token = _installed(monkeypatch)
    data = Path.home() / ".cache/dreamference/hub"
    data.mkdir(parents=True)
    for number in range(25):
        (data / f"{number:02}").touch()
    _refusing(monkeypatch, monkeypatch, data.resolve())
    assert _wipe(token, TAG) == 1
    out = capsys.readouterr().out
    assert f"{data / '00'}, " in out and f"{data / '09'} and 15 more; retry wipe" in out
    assert str(data / "10") not in out


def test_a_wipe_that_cannot_delete_the_program_says_what_is_left(monkeypatch, capsys):
    """Windows deletes no running program; the data and the key are gone, so it is wiped."""
    auth, program, token = _installed(monkeypatch)
    _refusing(monkeypatch, monkeypatch, program.resolve())
    assert _wipe(token, TAG) == 0
    out = capsys.readouterr().out
    assert "wiped; delete by hand on it: " in out and str(Path(".local/share/dreamference")) in out
    assert auth.read_text() == "" and program.is_file()
    assert not NodeServe.consume_wipe_token(TAG, token, spend=False)


def test_authorize_prints_a_token_the_pairing_keeps(capsys):
    key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA test"
    assert NodeServe.authorize(key)
    out = capsys.readouterr().out
    record: dict = {}
    shown = NodePairing.keep_wipe_token(record, out)
    assert len(record["wipe_token"]) == 48 and "wipe-token" not in shown
    assert NodeServe.consume_wipe_token(NodeServe.key_tag(key), record["wipe_token"], spend=False)


@pytest.mark.parametrize("local_only", [True, False])
def test_a_pairing_that_was_not_confirmed_is_removed_on_a_machine_that_is_no_primary(
    paired, store, monkeypatch, local_only
):
    """#1756: it said "No paired node named", and the key stayed there."""
    NodePairing._save({**NodePairing.stored(NODE_ID), "unconfirmed": True})
    requests = []

    def run(_cls, _record, request, **_):
        requests.append(request)
        return subprocess.CompletedProcess([], 0, "unpaired\n", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    assert NodeRemove.question("spark-2", wipe=False)
    result = NodeRemove.remove(NODE_ID, store, local_only=local_only)
    assert result["removed"] and NodePairing.stored(NODE_ID) is None
    assert ("unpair" in requests) is not local_only
    assert ("node-key" in result["unconfirmed"]) is local_only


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
    monkeypatch.setattr(sys, "prefix", str(install / "venv"))
    (install / "venv").mkdir()
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(parents=True, exist_ok=True)
    departing = NodePairing.authorized_line(
        "ssh-ed25519 AAAAdeparting fixture", f"serve-job --key {TAG}"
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
    assert (install / "venv").is_dir()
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
        "ssh-ed25519 AAAAdeparting fixture", f"serve-job --key {TAG}"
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


TWIN_ID = "0a1b2c3d-0000-4000-8000-00000000abce"


@pytest.mark.parametrize("options", [[], ["--local-only"], ["--yes"], ["--yes", "--wipe"]])
@pytest.mark.parametrize("wanted", ["spark-2", "SPARK-2", "0a1b2c3d", "10.0.0.2"])
def test_a_name_that_fits_two_nodes_removes_neither_and_names_both(
    paired, store, monkeypatch, capsys, options, wanted
):
    """#1964: the first of the two was removed."""
    from dreamference.accounts import accounts_enterprise_admin, accounts_store  # noqa: F401
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.setattr(accounts_store, "AccountsStore", lambda: store)
    twin = {**NodePairing.stored(NODE_ID), "node": TWIN_ID}
    if wanted == "10.0.0.2":  # what one is called is where the other one is
        twin |= {"name": wanted, "address": "10.0.0.3"}
    NodePairing._save(twin)
    paths = [NodePairing.record_path(node) for node in (NODE_ID, TWIN_ID)]
    before = [path.read_bytes() for path in paths]
    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(["node", "remove", wanted, *options])
    said = capsys.readouterr().out
    assert exited.value.code == 1 and "nothing was removed" in said
    assert all(f"`ragon-admin node remove {node}`" in said for node in (NODE_ID, TWIN_ID))
    assert not NodePairing.remove(wanted)
    said = capsys.readouterr().out
    assert said.count("\n") == 1 and NODE_ID in said and TWIN_ID in said
    assert paired == [] and _key_live(store)
    assert [path.read_bytes() for path in paths] == before


def test_an_id_removes_its_node_whatever_the_others_are_called(paired, store):
    """#1964: a whole id is one node's, also when it is the name of another node."""
    NodePairing._save({**NodePairing.stored(NODE_ID), "node": TWIN_ID, "name": NODE_ID})
    assert NodeRemove.remove(NODE_ID, store, local_only=True)["removed"]
    assert NodePairing.stored(NODE_ID) is None and NodePairing.stored(TWIN_ID) is not None
    NodePairing._save({"node": "b" * 32, "name": "house"})
    NodePairing._save({"node": "house-2", "name": "b" * 32})
    assert NodeRemove.remove("b" * 32, store, local_only=True)["removed"]
    assert NodePairing.stored("b" * 32) is None and NodePairing.stored("house-2") is not None


def _host_keys(count: int) -> list[str]:
    head = b"\0\0\0\x0bssh-ed25519\0\0\0 "
    keys = (base64.b64encode(head + bytes([n]) * 32).decode() for n in range(1, count + 1))
    return [f"ssh-ed25519 {key}" for key in keys]


@pytest.mark.skipif(not shutil.which("ssh-keygen"), reason="needs ssh-keygen")
@pytest.mark.parametrize("primary", [True, False])
@pytest.mark.parametrize("options", [[], ["--local-only"]])
def test_a_host_pin_without_a_record_goes_with_the_command_the_refusal_names(
    store, monkeypatch, capsys, primary, options
):
    """#1962: the refusal named `node remove <id> --local-only`, which did not know the node."""
    from dreamference.accounts import accounts_enterprise_admin, accounts_store  # noqa: F401
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.setattr(accounts_store, "AccountsStore", lambda: store)
    monkeypatch.setattr(NodeCertificate, "is_primary", lambda: primary)
    old, new, others = _host_keys(3)
    other = "0a1b2c3d-0000-4000-8000-00000000abce"
    assert NodePairing.pin_host_keys(NODE_ID, [old]) and NodePairing.pin_host_keys(other, [others])
    assert not NodePairing.pin_host_keys(NODE_ID, [new])
    named = re.search(r"`ragon-admin (node remove [^`]+)`", capsys.readouterr().out)
    assert named is not None and named[1].endswith(f"{NODE_ID} --local-only")
    command = ["node", "remove", NODE_ID, *options]
    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(command)
    assert exited.value.code == 0
    assert "The host key that was saved for" in capsys.readouterr().out
    assert NodePairing.pin_host_keys(NODE_ID, [new])
    assert not NodePairing.pin_host_keys(other, [new]), "the pin of another node stays"


@pytest.mark.parametrize("kept_by", ["a damaged record", "an open removal", "a wipe"])
def test_a_host_pin_that_something_may_need_stays(store, monkeypatch, kept_by):
    monkeypatch.setattr(NodeCertificate, "is_primary", lambda: False)
    old, new = _host_keys(2)
    assert NodePairing.pin_host_keys(NODE_ID, [old])
    paths = {
        "a damaged record": NodePairing.record_path(NODE_ID),
        "an open removal": NodePairing.removal_path(NODE_ID),
    }
    if path := paths.get(kept_by):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("[]" if "record" in kept_by else "{}", encoding="utf-8")
    result = NodeRemove.remove(NODE_ID, store, wipe=kept_by == "a wipe")
    assert not result["removed"] and result["revoked"] == []
    assert not NodePairing.pin_host_keys(NODE_ID, [new])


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


def test_an_old_record_without_any_pairing_id_is_removed(paired, store):
    record = json.loads(NodePairing.record_path(NODE_ID).read_text())
    assert not {"membership", "pairing_request", "pairing"} & set(record)
    result = NodeRemove.remove(NODE_ID, store, local_only=True)
    assert result["removed"] and result["failed"] == []
    assert not NodePairing.record_path(NODE_ID).exists()


@pytest.fixture
def cluster(paired, monkeypatch, tmp_path):
    """The machine is a primary; the revocation and the timers are stand-ins."""
    NodeSettings.set_self_primary()
    monkeypatch.setattr(NodeCertificate, "revoke", classmethod(lambda cls, node_id: None))
    monkeypatch.setattr(NodePoolTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(NodePoolTimer, "look_now", classmethod(lambda cls: True))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate-state")
    return paired


@pytest.fixture
def removal_ssh(cluster, monkeypatch):
    """Stand in for an older node that withdraws its certificate before dropping the key."""
    state = {"code": 255, "stderr": "Connection refused", "certified": True, "paired": True}
    requests = cluster

    def ssh(cls, record, request, **kwargs):
        assert record["node"] == NODE_ID and state["paired"]
        requests.append(request)
        stdout, stderr, code = "", "", 0
        if request == "cluster-leave":
            code, stderr = state["code"], state["stderr"]
        elif request == "certificate-install":
            payload = json.loads(kwargs["input_text"])
            assert payload["certificate"] == payload["trust"] == ""
            state["certified"] = False
        elif request == "unpair":
            assert not state["certified"], "the certificate must be withdrawn before unpair"
            state["paired"] = False
            stdout = "unpaired\n"
        else:
            pytest.fail(f"unexpected SSH request: {request}")
        return subprocess.CompletedProcess([], code, stdout, stderr)

    monkeypatch.setattr(NodeCertificate, "signed", lambda *_: "fixture-token")
    monkeypatch.setattr(NodePairing, "run", classmethod(ssh))
    return state, requests


@pytest.mark.parametrize(
    ("code", "kind", "windows_lines", "retry"),
    [
        pytest.param(1, "native", False, False, id="native-refusal"),
        pytest.param(1, "admin", False, False, id="admin-refusal"),
        pytest.param(1, "native", True, False, id="crlf-with-preamble"),
        pytest.param(1, "native", False, True, id="retry-after-no-connection"),
        pytest.param(2, "native", False, False, id="exit-2"),
    ],
)
def test_refused_leave_with_powershell_exit_code_still_unpairs(
    removal_ssh, store, code, kind, windows_lines, retry
):
    state, requests = removal_ssh
    if retry:
        first = NodeRemove.remove(NODE_ID, store)
        assert requests == ["cluster-leave"] and first["unconfirmed"]
        assert RemovedNodes.path(NODE_ID).is_file()
        requests.clear()

    refusal = REFUSAL
    if kind == "native":
        source = Path(__file__).resolve().parents[1] / "ragon-rs/src/node_pairing.rs"
        declaration = source.read_text(encoding="utf-8").split('pub const REFUSAL: &str = "', 1)[1]
        refusal = declaration.split('";', 1)[0].replace("\\\n", "")
    stderr = f"SSH diagnostic\r\n{refusal}\r\n" if windows_lines else f"{refusal}\n"
    state.update(code=code, stderr=stderr)
    result = NodeRemove.remove(NODE_ID, store)

    assert requests == ["cluster-leave", "certificate-install", "unpair"], result["message"]
    assert not state["certified"] and not state["paired"]
    assert result["removed"] and not result["failed"] and not result["unconfirmed"]
    assert all(filename in result["message"] for filename in ("node.pem", "node.key", "trust.pem"))
    assert not RemovedNodes.path(NODE_ID).exists()


@pytest.mark.parametrize(
    ("code", "stderr"),
    [
        pytest.param(1, "Could not delete the cluster files.\n", id="unrelated-error"),
        pytest.param(1, "", id="no-stderr"),
        pytest.param(255, "Connection refused", id="no-connection"),
    ],
)
def test_failed_leave_without_a_forced_command_refusal_does_not_unpair(
    removal_ssh, store, code, stderr
):
    state, requests = removal_ssh
    state.update(code=code, stderr=stderr)

    result = NodeRemove.remove(NODE_ID, store)

    assert requests == ["cluster-leave"]
    assert state["certified"] and state["paired"]
    assert result["unconfirmed"] and RemovedNodes.path(NODE_ID).is_file()


def _open_removal(*steps: str, record_stays: bool = False) -> dict:
    """An open removal of the paired node, with these steps left."""
    record = json.loads(NodePairing.record_path(NODE_ID).read_text())
    DoorNodeList.place(NODE_ID, "127.0.0.1", 9)
    removal = {**RemovedNodes.begin(record, ask_node=True), STEPS: list(steps)}
    RemovedNodes._write(removal)
    if not record_stays:
        NodePairing.record_path(NODE_ID).unlink()
    return removal


def test_the_minute_check_leaves_a_node_that_is_being_paired_alone(cluster, monkeypatch):
    _open_removal(ROW, NODE)
    asked = []
    monkeypatch.setattr(RemovedNodes, "_ask", lambda removal: asked.append(removal) or (True, ""))
    entry = RemovedNodes.path(NODE_ID).read_text()
    with NodePairing.member_lock(NODE_ID):
        NodePoolCheck.tell_removed()
        assert RemovedNodes.path(NODE_ID).read_text() == entry
        assert asked == [] and NODE_ID in DoorNodeList.rows()
    NodePoolCheck.tell_removed()
    assert len(asked) == 1 and NODE_ID not in DoorNodeList.rows()
    assert RemovedNodes.all() == []


def test_a_request_to_leave_that_outlives_the_command_keeps_the_node_locked(
    cluster, store, monkeypatch
):
    answered = threading.Event()

    def ask(_removal):
        assert answered.wait(30)
        return False, "it said no"

    monkeypatch.setattr(RemovedNodes, "_ask", ask)
    monkeypatch.setattr(node_remove, "TELL_S", 0.2)
    before = set(threading.enumerate())
    try:
        result = NodeRemove.remove(NODE_ID, store)
        assert result["removed"] and result["unconfirmed"] == ["cluster-secrets"]
        with pytest.raises(BlockingIOError), NodePairing.member_lock(NODE_ID, wait=False):
            pytest.fail("the node can be paired while it is still asked to leave")
    finally:
        answered.set()
        for thread in set(threading.enumerate()) - before:
            thread.join(30)
    with NodePairing.member_lock(NODE_ID, wait=False):
        pass


@pytest.mark.parametrize("primary", [True, False])
def test_a_registration_of_a_new_pairing_outlives_the_removal_of_the_old_one(
    request, paired, store, monkeypatch, primary
):
    """#1442: the last sweep took what a node registered that was paired again meanwhile."""
    if primary:
        request.getfixturevalue("cluster")
    monkeypatch.delenv("CODEX_HOME", raising=False)
    owners = Path("~/.ragon/web/owners").expanduser()
    owners.mkdir(parents=True, mode=0o700)
    old, new = owners / "old.json", owners / "new.json"
    old.write_text(json.dumps({"owner": "old", "node_id": NODE_ID}), encoding="utf-8")
    record = NodePairing.stored(NODE_ID)
    asked, waits, order = threading.Event(), threading.Event(), []

    def pair_again():
        assert asked.wait(30)
        with NodePairing._pairing_alone(NODE_ID):
            order.append("paired")
            NodePairing.publish({**record, "membership": "new", "pairing": "new"})
            new.write_text(json.dumps({"owner": "new", "node_id": NODE_ID}), encoding="utf-8")
        waits.set()

    def answer(*_, **__):
        asked.set()
        waits.wait(0.5)  # a pairing that did not wait for the removal would be done by then
        order.append("answered")
        return (True, "") if primary else subprocess.CompletedProcess([], 0, "", "")

    if primary:
        monkeypatch.setattr(RemovedNodes, "_ask", answer)
    else:
        monkeypatch.setattr(NodePairing, "run", answer)
    again = threading.Thread(target=pair_again)
    again.start()
    result = NodeRemove.remove(NODE_ID, store)
    again.join(30)
    assert result["removed"] and "automation-owner-pairing" in result["revoked"]
    assert order == ["answered", "paired"]
    assert list(owners.iterdir()) == [new]


def test_a_follow_up_stops_when_the_node_has_a_record_again(cluster, monkeypatch):
    removal = _open_removal(ROW, NODE, record_stays=True)
    monkeypatch.setattr(RemovedNodes, "_ask", lambda _: pytest.fail("a paired node was asked"))
    entry = RemovedNodes.path(NODE_ID).read_text()
    record = NodePairing.record_path(NODE_ID).read_text()
    RemovedNodes.tell(removal)
    RemovedNodes.spread([removal])
    RemovedNodes.give_up(removal)
    read = {**removal, STEPS: [LIST], "why": "by hand"}
    assert NODE_ID in DoorNodeList.rows()
    assert RemovedNodes.path(NODE_ID).read_text() == entry
    RemovedNodes._write(read)
    entry = RemovedNodes.path(NODE_ID).read_text()
    RemovedNodes.was_read(read)
    assert RemovedNodes.path(NODE_ID).read_text() == entry
    assert NodePairing.record_path(NODE_ID).read_text() == record


def test_a_killed_removal_of_a_pushed_node_is_finished_by_the_same_command(
    cluster, store, monkeypatch, capsys
):
    record = {"node": NODE_ID, "name": "box", "user": "u", "ssh_port": 22, "address": "192.0.2.7"}
    NodePairing.publish({**record, "address_fixed": True, "paired_by_push": True})
    monkeypatch.setattr(NodePairing, "_verified_push", lambda *_: True)

    def push() -> bool:
        return NodePairing._push_locked("192.0.2.7", "u", 22, None, "primary")

    assert push() and "already paired" in capsys.readouterr().out

    def killed(*_args, **_kwargs):
        raise KeyboardInterrupt

    with monkeypatch.context() as patched:
        patched.setattr(NodeRemove, "_revoke", killed)
        with pytest.raises(KeyboardInterrupt):
            NodeRemove.remove(NODE_ID, store, local_only=True)
    assert not push()
    said = capsys.readouterr().out
    assert f"node remove {NODE_ID}" in said and "already paired" not in said
    result = NodeRemove.remove(NODE_ID, store, local_only=True)
    assert result["removed"], result
    assert NodePairing.paired() == [] and RemovedNodes.all() == []


def test_a_repeated_push_finishes_a_publication_that_stopped_halfway(cluster, monkeypatch, capsys):
    record = {"node": NODE_ID, "name": "box", "user": "u", "ssh_port": 22, "address": "192.0.2.7"}
    record |= {"address_fixed": True, "paired_by_push": True}
    NodePairing.publish(dict(record))
    removal = _open_removal(LIST, ROW, NODE)
    NodePairing.publish(dict(record))
    RemovedNodes._write(removal)  # The primary stopped before it deleted the entry.
    monkeypatch.setattr(NodePairing, "_verified_push", lambda *_: True)
    assert NodePairing._push_locked("192.0.2.7", "u", 22, None, "primary")
    assert "already paired" in capsys.readouterr().out
    assert NodePairing.is_member(NODE_ID)


def test_a_repeated_push_and_a_removal_take_turns(cluster, monkeypatch, capsys):
    record = {"node": NODE_ID, "name": "box", "user": "u", "ssh_port": 22, "address": "192.0.2.7"}
    record |= {"address_fixed": True, "paired_by_push": True}
    NodePairing.publish(record)
    monkeypatch.setattr(NodePairing, "_verified_push", lambda *_: True)
    settle, met = NodePairing.settle, []

    def removal_begins_first(node_id):
        """A removal that starts here goes as far as its entry, unless it has to wait."""
        try:
            with NodePairing.member_lock(node_id, wait=False):
                RemovedNodes.begin(record, ask_node=True)
                met.append("began")
        except BlockingIOError:
            met.append("waits")
        settle(node_id)

    monkeypatch.setattr(NodePairing, "settle", removal_begins_first)
    paired = NodePairing._push_locked("192.0.2.7", "u", 22, None, "primary")
    assert met == ["waits"] and paired and NodePairing.is_member(NODE_ID)
    assert "already paired" in capsys.readouterr().out


def test_a_repeated_push_reads_the_record_again_once_it_has_its_turn(cluster, monkeypatch, capsys):
    record = {"node": NODE_ID, "name": "box", "user": "u", "ssh_port": 22, "address": "192.0.2.7"}
    record |= {"address_fixed": True, "paired_by_push": True}
    NodePairing.publish(record)
    monkeypatch.setattr(NodePairing, "_verified_push", lambda *_: True)
    member_lock = NodePairing.member_lock

    def removed_first(node_id, **options):
        NodePairing.record_path(node_id).unlink()
        return member_lock(node_id, **options)

    monkeypatch.setattr(NodePairing, "member_lock", removed_first)
    assert not NodePairing._push_locked("192.0.2.7", "u", 22, None, "primary")
    said = capsys.readouterr().out
    assert "already paired" not in said and "again" in said


KEY_A = "ssh-ed25519 AAAAdeparting a"
KEY_B = "ssh-ed25519 AAAAarriving b"


def _meanwhile(monkeypatch, target: Path, other) -> list[threading.Thread]:
    """Runs `other` while the next new `target` is being written, after the old one was read."""
    threads: list[threading.Thread] = []
    stage = tempfile.mkstemp

    def hooked(*args, **kwargs):
        if not threads and kwargs.get("prefix") == f".{target.name}.":
            threads.append(threading.Thread(target=other))
            threads[0].start()
            threads[0].join(0.5)  # it ends here unless it waits for the writer
        return stage(*args, **kwargs)

    monkeypatch.setattr(tempfile, "mkstemp", hooked)
    return threads


@pytest.mark.parametrize("first", ["authorize", "unpair", "revoke a push"])
def test_two_changes_of_the_authorized_keys_do_not_undo_each_other(monkeypatch, first):
    tag_a = NodeServe.key_tag(KEY_A)
    assert NodeServe.authorize(KEY_A, issue_wipe=False)

    def authorize() -> None:
        assert NodeServe.authorize(KEY_B, issue_wipe=False)

    def unpair() -> None:
        assert NodeServe.unauthorize(tag_a)

    def revoke() -> None:
        assert NodeServe.revoke_push(tag_a)

    outer, other = {
        "authorize": (authorize, unpair),
        "unpair": (unpair, authorize),
        "revoke a push": (revoke, authorize),
    }[first]
    threads = _meanwhile(monkeypatch, NodeServe.authorized_keys(), other)
    outer()
    threads[0].join(10)
    keys = NodeServe.authorized_keys().read_text()
    assert "AAAAarriving" in keys
    assert "AAAAdeparting" not in keys


@pytest.mark.parametrize("first", ["issue", "revoke a push"])
def test_two_changes_of_the_wipe_tokens_do_not_undo_each_other(monkeypatch, first):
    other_tag = "f" * 16
    spent = NodeServe.issue_wipe_token(TAG)
    NodeServe.issue_wipe_token("e" * 16)

    def outer() -> None:
        if first == "issue":
            NodeServe.issue_wipe_token(other_tag)
        else:
            NodeServe.revoke_push("e" * 16)

    threads = _meanwhile(
        monkeypatch, NodeServe.wipe_tokens(), lambda: NodeServe.consume_wipe_token(TAG, spent)
    )
    outer()
    threads[0].join(10)
    assert not NodeServe.consume_wipe_token(TAG, spent, spend=False)


def test_a_revocation_while_a_pairing_is_finished_is_not_undone(monkeypatch):
    probe = f"{node_pairing.PAIRING_PROBE_PREFIX}{NodeServe.key_tag(KEY_A)}"
    assert NodeServe.authorize(KEY_A, probe_only=True)
    authorize = NodeServe.authorize.__func__
    revoked: list[bool] = []

    def hooked(cls, *args, **kwargs):
        # The probe key was found, the promoted line is not written yet.
        revoked.append(NodeServe.unauthorize(probe))
        return authorize(cls, *args, **kwargs)

    monkeypatch.setattr(NodeServe, "authorize", classmethod(hooked))
    assert not NodeServe.finish_pairing(KEY_A)
    assert revoked == [True]
    assert "AAAAdeparting" not in NodeServe.authorized_keys().read_text()


@pytest.mark.parametrize("change", ["authorize", "finish a pairing"])
def test_a_pairing_takes_the_lock_of_the_pin_before_that_of_the_keys(monkeypatch, change):
    """`cluster-leave` holds the pin's when it asks for the keys': the other way round both wait."""
    if change != "authorize":
        assert NodeServe.authorize(KEY_A, probe_only=True)
    free: list[bool] = []

    def leave() -> None:
        with NodeServe.keys_lock():
            free.append(True)

    def refusal(cls, *args, **kwargs):
        thread = threading.Thread(target=leave, daemon=True)
        thread.start()
        thread.join(2)
        free.append(not thread.is_alive())

    monkeypatch.setattr(NodeAdminRuntime, "pairing_refusal", classmethod(refusal))
    assert (NodeServe.authorize if change == "authorize" else NodeServe.finish_pairing)(KEY_A)
    assert free == [True, True]


# -- an unpair or a wipe whose answer was lost (#1751) ------------------------------------------------


REFUSED = "u@10.0.0.2: Permission denied (publickey)."
KEY_REFUSED = "refuses this primary's pairing key"


class CutNode:
    """A node over a connection that ends at `cut`; it refuses the key once it has dropped it."""

    def __init__(self, monkeypatch, done, cut):
        self.key, self.done, self.cut, self.asked = True, done, cut, []
        monkeypatch.setattr(NodePairing, "run", self.run)

    def run(self, _record, request, **_):
        self.asked.append(request)
        if not self.key:
            return subprocess.CompletedProcess([], 255, "", REFUSED)
        if self.cut == "before the request":
            self.cut = "nowhere"
            return subprocess.CompletedProcess([], 255, "", "Connection refused")
        self.key = False
        said = {"in the answer": self.done[:-2], "after the answer": self.done}.get(self.cut, "")
        return subprocess.CompletedProcess([], 255, said, "Connection reset by peer")


@pytest.mark.parametrize(("wipe", "done"), [(True, "wiped\n"), (False, "unpaired\n")])
@pytest.mark.parametrize("cut", ["before the answer", "in the answer"])
def test_the_run_after_a_lost_answer_says_that_the_node_refuses_the_key(
    paired, store, monkeypatch, wipe, done, cut
):
    node = CutNode(monkeypatch, done, cut)
    first = NodeRemove.remove("spark-2", store, wipe=wipe)
    assert not first["removed"] and not first["wiped"]
    assert "Connection reset by peer" in first["message"] and KEY_REFUSED not in first["message"]
    again = NodeRemove.remove("spark-2", store, wipe=wipe)
    # Nobody has seen the node: a new install refuses the key in the same words.
    assert not again["removed"] and not again["wiped"]
    assert KEY_REFUSED in again["message"] and "cannot check" in again["message"]
    assert "--local-only" in again["message"]
    kept = NodePairing.stored(NODE_ID)
    assert "wipe_confirmed" not in kept and "unpair_confirmed" not in kept
    assert len(node.asked) == 2
    ended = NodeRemove.remove("spark-2", store, local_only=True)
    assert ended["removed"] and not ended["wiped"] and ended["unconfirmed"] == ["node-key"]


@pytest.mark.parametrize("said", ["", "; delete by hand on it: ~/.ragon"])
@pytest.mark.parametrize(("wipe", "word"), [(True, "wiped"), (False, "unpaired")])
def test_an_answer_that_arrived_before_the_connection_was_cut_counts(
    paired, store, monkeypatch, wipe, word, said
):
    CutNode(monkeypatch, f"{word}{said if wipe else ''}\n", "after the answer")
    result = NodeRemove.remove("spark-2", store, wipe=wipe)
    assert result["removed"] and result["wiped"] is wipe and result["unconfirmed"] == []


@pytest.mark.parametrize(
    "given",
    [
        (1, "not wiped: some of the data could not be deleted; retry wipe\n", ""),
        (255, "not wiped: some of the data could not be deleted; retry wipe\n", "Connection reset"),
        (1, "", "[Errno 13] Permission denied: '/home/u/.ssh/authorized_keys'"),
        (255, "", f'Load key "/home/u/.ssh/ragon-node_ed25519": Permission denied\n{REFUSED}'),
        (255, "", "Host key verification failed."),
    ],
)
@pytest.mark.parametrize("wipe", [True, False])
def test_a_refusal_for_another_reason_is_not_taken_for_a_dropped_key(
    paired, store, monkeypatch, wipe, given
):
    code, out, err = given
    answer = subprocess.CompletedProcess([], code, out, err)
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: answer)
    result = NodeRemove.remove("spark-2", store, wipe=wipe)
    assert not result["removed"] and not result["wiped"] and KEY_REFUSED not in result["message"]
    reason = (out if wipe and out else err).strip().splitlines()
    assert not reason or reason[-1] in result["message"]


def test_a_wipe_cut_before_it_reached_the_node_is_done_by_the_next_run(paired, store, monkeypatch):
    node = CutNode(monkeypatch, "wiped\n", "before the request")
    assert not NodeRemove.remove("spark-2", store, wipe=True)["removed"] and node.key
    node.cut = "after the answer"
    assert NodeRemove.remove("spark-2", store, wipe=True)["wiped"]


def test_these_fakes_are_never_asked_about_the_advisor_service(paired, monkeypatch, tmp_path):
    monkeypatch.setenv("SYSTEMROOT", str(tmp_path))  # what makes a system have a service manager

    def refuse(argv, **_):
        raise AssertionError(f"not a command of these fakes: {argv}")

    monkeypatch.setattr(node_pairing.subprocess, "run", refuse)
    assert NodePairing.stop_stage(NodePairing.stored(NODE_ID)) == ""
