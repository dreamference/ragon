"""`ragon-admin node become-primary`, `join` and `archive`, through the command line (tracker #1115)."""

import json
import sys
import tarfile
from contextlib import closing, suppress
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_service import UNIT, AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.groups import GROUPS_FILE
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.cluster_archive import MANIFEST, ClusterArchive
from dreamference.node.cluster_archive_error import ClusterArchiveError
from dreamference.node.cluster_door_setup import ClusterDoorSetup
from dreamference.node.cluster_join import ClusterJoin
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_tls import NODE_FILE, ClusterTls
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import INFO_OPERATION, PAIRING_PROBE_PREFIX, NodePairing
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_completion import PairingCompletion
from dreamference.node.secondary_pairing import SecondaryPairing
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord
from dreamference.node.service_key import ServiceKey

OLD_PRIMARY = "5f0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11"
NEW_PRIMARY = "7b0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c22"
PASSWORD = "disposable-fixture-password"
KEY = "ssh-ed25519 " + "A" * 68
OWN_KEY = "sk-ragon-" + "o" * 43
OLD_KEY = "sk-ragon-" + "p" * 43
REQUEST = SimpleNamespace(primary_id=NEW_PRIMARY)
OWN_LINE = "ssh-ed25519 " + "B" * 68 + " me@example"

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the door is set up on Linux only")


def _cli(*args):
    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(["node", *args])
    return result.value.code


@pytest.fixture(autouse=True)
def machine(monkeypatch):
    """A machine whose name on the network is free and whose door opens."""
    calls = {"door": [], "holder": None}
    monkeypatch.setattr(ClusterName, "holder", classmethod(lambda cls, label: calls["holder"]))
    monkeypatch.setattr(ClusterDoorSetup, "installed", classmethod(lambda cls, user: False))

    def door(cls, *, yes=False, name=None):
        calls["door"].append(name)
        return calls.get("answer", 0)

    monkeypatch.setattr(ClusterDoorSetup, "install", classmethod(door))
    monkeypatch.setattr(sys, "platform", "linux")
    return calls


@pytest.fixture
def service(monkeypatch):
    """The accounts service's unit, running; the file it returns is there while it runs."""
    unit = AccountsService.unit_dir() / UNIT
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text("[Service]\n")
    runs = Path.home() / "accounts-service-runs"
    runs.write_text("")

    def systemctl(cls, verb, *_):
        if verb == "is-active":
            return 0 if runs.exists() else 3
        if verb == "stop":
            runs.unlink(missing_ok=True)
        elif verb == "start":
            runs.write_text("")
        return 0

    monkeypatch.setattr("shutil.which", lambda name, **_: f"/usr/bin/{name}")
    monkeypatch.setattr(AccountsService, "systemctl", classmethod(systemctl))
    return runs


def _primary(name="ada"):
    """Makes this machine a primary with one person, one group file and one folder."""
    NodeIdentity.ensure()
    NodeSettings.set_self_primary()
    accounts = AccountsStore.default_path().parent
    store = AccountsStore()
    with closing(store.db):
        user = store.create_user(name, PASSWORD)
    (accounts / GROUPS_FILE).write_text('{"groups": []}')
    folder = accounts.parent / "users" / user["user_id"]
    folder.mkdir(parents=True)
    (folder / "notes.txt").write_text("kept as it is")
    ServiceKey.write(OWN_KEY)
    return folder


def _tree(top):
    return {
        str(path.relative_to(top)): path.read_bytes() for path in top.rglob("*") if path.is_file()
    }


def _node(cluster="lab"):
    """Makes this machine a paired node of a primary that is gone."""
    NodeIdentity.ensure()
    NodeSettings.set_pinned_primary(OLD_PRIMARY)
    ClusterName.remember(cluster)
    ServiceKey.write(OLD_KEY)
    path = NodeServe.authorized_keys()
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_text(OWN_LINE + "\n")
    assert NodeServe.authorize(KEY)
    certificate = ClusterTls.directory() / NODE_FILE
    certificate.parent.mkdir(parents=True, exist_ok=True)
    certificate.write_text("the old cluster's certificate and key")


def test_a_node_whose_primary_is_gone_becomes_an_empty_primary_of_the_same_name(machine, capsys):
    _node()
    assert _cli("become-primary", "--yes") == 0
    assert NodeSettings.role() == "primary" and NodeSettings.pinned_primary() is None
    assert ClusterName.label() == "lab" and machine["door"] == [None]
    assert NodePairing.paired() == []
    # The old primary can no longer run anything here; the user's own login stays.
    assert NodeServe.authorized_keys().read_text() == OWN_LINE + "\n"
    assert ServiceKey.read() not in (None, OLD_KEY)
    assert not (ClusterTls.directory() / NODE_FILE).exists()
    # It works: the first account made here is the admin, and signs in.
    store = AccountsStore()
    with closing(store.db):
        assert store.first_account_open()
        assert store.create_user("ada", PASSWORD)["role"] == "admin"
    assert "node user add" in capsys.readouterr().out


def test_the_name_is_not_taken_while_the_old_primary_still_answers(machine, capsys):
    _node()
    machine["holder"] = "192.0.2.7"
    before = NodeSettings.path().read_bytes()
    assert _cli("become-primary", "--yes") == 1
    assert "lab.local is in use by 192.0.2.7" in capsys.readouterr().out
    assert NodeSettings.path().read_bytes() == before and machine["door"] == []
    assert len(NodeServe.authorized_keys().read_text().splitlines()) == 2


def test_another_name_can_be_chosen_and_an_unusable_one_changes_nothing(capsys):
    _node()
    assert _cli("become-primary", "--name", "no good", "--yes") == 1
    assert "cannot be a cluster's name" in capsys.readouterr().out
    assert NodeSettings.pinned_primary() == OLD_PRIMARY
    assert _cli("become-primary", "--name", "attic", "--yes") == 0
    assert ClusterName.label() == "attic"


def test_a_node_that_does_not_know_its_clusters_name_says_which_one_it_takes(capsys):
    _node(cluster=None)
    assert _cli("become-primary", "--yes") == 0
    said = capsys.readouterr().out
    assert "name of the old cluster is not known here; this one becomes ragon" in said
    assert "--name" in said and ClusterName.label() == "ragon"


def test_becoming_a_primary_asks_first_and_changes_nothing_without_a_yes(monkeypatch, capsys):
    _node()
    monkeypatch.setattr(sys.stdin, "isatty", lambda: False)
    assert _cli("become-primary") == 1
    assert "--yes" in capsys.readouterr().out
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr("builtins.input", lambda _: "n")
    assert _cli("become-primary") == 1
    assert NodeSettings.pinned_primary() == OLD_PRIMARY


def test_an_unpaired_node_becomes_a_primary_or_may_join(terminal, monkeypatch):
    """A machine that waits for a primary (`unpaired`, R4) follows none and is none."""
    folder = _primary("former")
    NodeSettings.write_value("auth", None)
    NodeSettings.write_value("unpaired", True)
    assert ClusterJoin._unavailable(NodeIdentity.read(), None) == ""
    monkeypatch.setattr("builtins.input", lambda _: "n")
    assert _cli("become-primary") == 1 and folder.exists()
    assert _cli("become-primary", "--yes") == 0
    assert NodeSettings.role() == "primary" and not folder.exists()
    assert len(ClusterArchive.archives()) == 1


def test_accounts_left_on_a_node_are_archived_not_reused():
    _primary("former")
    NodeSettings.set_pinned_primary(OLD_PRIMARY)
    assert _cli("become-primary", "--yes") == 0
    store = AccountsStore()
    with closing(store.db):
        assert [user for user in store.list_users() if not user["service"]] == []
    (kept,) = ClusterArchive.archives()
    assert [user["username"] for user in ClusterArchive.users_in(kept / "accounts")] == ["former"]


def test_a_primary_and_a_single_box_keep_their_accounts(machine):
    folder = _primary()
    before = _tree(folder.parents[1] / "accounts")
    assert _cli("become-primary") == 0
    assert _tree(folder.parents[1] / "accounts") == before
    NodeSettings.write_value("auth", None)  # a single box: it has accounts and no role yet
    assert _cli("become-primary") == 0
    assert NodeSettings.role() == "primary" and ClusterArchive.archives() == []
    store = AccountsStore()
    with closing(store.db):
        assert "ada" in [user["username"] for user in store.list_users()]


def test_a_door_that_did_not_open_is_named_and_a_second_run_finishes(machine, capsys):
    _node()
    machine["answer"] = 1
    assert _cli("become-primary", "--yes") == 1
    assert "ragon-admin node door --install" in capsys.readouterr().out
    machine["answer"] = 0
    assert _cli("become-primary") == 0
    assert "already a primary" in capsys.readouterr().out


# -- join ------------------------------------------------------------------------------------------


@pytest.fixture
def terminal(monkeypatch, capsys):
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    # On the class: pytest puts another object in sys.stdout for the test itself.
    monkeypatch.setattr(type(sys.stdout), "isatty", lambda _: True)


def _finish(monkeypatch, ends):
    """The last step of the pairing: `ends` is what the primary's side comes to."""

    def finish(cls, call, record, *, quiet=False):
        assert NodeSettings.primary_unchosen(), "the pairing refuses a machine with a role"
        assert not AccountsStore.default_path().exists()
        return ends()

    monkeypatch.setattr(SecondaryPairing, "_finish", classmethod(finish))


def _follow():
    NodeSettings.set_pinned_primary(NEW_PRIMARY)
    return 0


def test_joining_archives_accounts_and_folders_untouched_and_they_can_be_exported(
    monkeypatch, tmp_path, capsys
):
    folder = _primary()
    data = folder.parents[1]
    accounts, users = _tree(data / "accounts"), _tree(data / "users")
    _finish(monkeypatch, _follow)
    assert ClusterJoin._finish(None, REQUEST) == 0
    assert NodeSettings.role() == "secondary"
    assert not (data / "accounts").exists() and not (data / "users").exists()
    assert ServiceKey.read() is None, "the old cluster's key is of no use in the new one"
    (kept,) = ClusterArchive.archives()
    assert (_tree(kept / "accounts"), _tree(kept / "users")) == (accounts, users)
    assert kept.stat().st_mode & 0o077 == 0 and str(kept) in capsys.readouterr().out

    # On the node it is now, through the command line.
    assert _cli("archive", "list") == 0
    assert "1 user(s): ada" in capsys.readouterr().out
    out = tmp_path / "export.tar.gz"
    assert _cli("archive", "export", "--out", str(out)) == 0
    assert out.stat().st_mode & 0o077 == 0
    with tarfile.open(out) as tar:
        names = tar.getnames()
        listing = json.load(tar.extractfile("users.json"))
        notes = tar.extractfile(f"users/{folder.name}/notes.txt").read()
    assert notes == b"kept as it is" and GROUPS_FILE in names
    assert not [name for name in names if name.endswith((".db", ".pem", ".key"))]
    assert (_tree(kept / "accounts"), _tree(kept / "users")) == (accounts, users)
    # Another primary takes the exported people, password included.
    store = AccountsStore(tmp_path / "other.db")
    with closing(store.db):
        assert store.import_json(json.dumps(listing)) >= 1
        assert "ada" in [user["username"] for user in store.list_users()]
    # An existing file is not replaced.
    assert _cli("archive", "export", kept.name, "--out", str(out)) == 1


def test_the_archive_is_named_when_only_the_end_of_the_join_is_missing(monkeypatch, capsys):
    """#5516: this machine is a member then, and the next run archives nothing."""
    _primary()
    _finish(monkeypatch, lambda: _follow() + 1)
    assert ClusterJoin._finish(None, REQUEST) == 1
    (kept,) = ClusterArchive.archives()
    assert str(kept) in capsys.readouterr().out


def _stopped():
    raise KeyboardInterrupt


@pytest.mark.parametrize("ends", [lambda: 1, _stopped], ids=["refused", "stopped"])
def test_a_pairing_that_does_not_finish_leaves_the_primary_as_it_was(monkeypatch, ends):
    folder = _primary()
    before = _tree(folder.parents[1] / "accounts"), _tree(folder.parents[1] / "users")
    settings = json.loads(NodeSettings.path().read_text())
    _finish(monkeypatch, ends)
    with suppress(KeyboardInterrupt):
        assert ClusterJoin._finish(None, REQUEST) == 1
    after = _tree(folder.parents[1] / "accounts"), _tree(folder.parents[1] / "users")
    assert after == before and json.loads(NodeSettings.path().read_text()) == settings
    assert ServiceKey.read() == OWN_KEY and ClusterArchive.archives() == []


@pytest.fixture
def killed_while_joining():
    """Leaves what `kill -9` leaves in the middle of the last step: nothing after the yield runs."""
    held = []

    def kill():
        held.append(ClusterArchive.aside("join"))
        held[-1].__enter__()

    yield kill
    for aside in held:
        with suppress(ClusterArchiveError):
            aside.gen.close()


def test_a_join_that_was_killed_is_put_back_by_the_next_command(
    terminal, capsys, killed_while_joining
):
    folder = _primary()
    killed_while_joining()
    assert NodeSettings.role() == "single" and not folder.exists()
    assert _cli("become-primary") == 0
    assert "did not end" in capsys.readouterr().out
    assert NodeSettings.role() == "primary" and (folder / "notes.txt").exists()
    assert ClusterArchive.archives() == []


def test_an_archive_is_kept_when_the_kill_came_after_the_membership(killed_while_joining):
    _primary()
    killed_while_joining()
    NodeSettings.set_pinned_primary(NEW_PRIMARY)
    assert ClusterArchive.recover() is False
    (kept,) = ClusterArchive.archives()
    assert json.loads((kept / MANIFEST).read_text())["state"] == "kept"
    assert (kept / "accounts" / "accounts.db").exists()


def test_nothing_is_overwritten_when_an_archive_is_put_back(killed_while_joining):
    _primary()
    killed_while_joining()
    place = AccountsStore.default_path().parent
    place.mkdir()
    (place / "new").write_text("made since")
    with pytest.raises(ClusterArchiveError, match="exists again"):
        ClusterArchive.recover()
    (kept,) = ClusterArchive.archives()
    assert (place / "new").read_text() == "made since"
    assert (kept / "accounts" / "accounts.db").exists()


def test_a_primary_with_nothing_to_archive_stays_one_when_the_pairing_fails(monkeypatch):
    NodeIdentity.ensure()
    NodeSettings.set_self_primary()
    _finish(monkeypatch, lambda: 1)
    assert ClusterJoin._finish(None, REQUEST) == 1
    assert NodeSettings.role() == "primary" and ClusterArchive.archives() == []


def test_a_move_that_fails_half_way_is_undone(monkeypatch):
    folder = _primary()
    rename = Path.rename

    def failing(self, target):
        if self.name == "users" and "cluster-archives" in str(target):
            raise OSError("no space")
        return rename(self, target)

    monkeypatch.setattr(Path, "rename", failing)
    with (
        pytest.raises(ClusterArchiveError, match="nothing was archived"),
        ClusterArchive.aside("x"),
    ):
        pytest.fail("the body must not run")
    assert NodeSettings.role() == "primary" and (folder / "notes.txt").exists()
    assert AccountsStore.default_path().exists() and ClusterArchive.archives() == []


def test_the_files_do_not_move_while_the_accounts_service_runs(monkeypatch):
    folder = _primary()

    def stays(cls, note):
        raise OSError("the accounts service did not stop")

    monkeypatch.setattr(AccountsService, "pause", classmethod(stays))
    with pytest.raises(OSError, match="did not stop"), ClusterArchive.aside("join"):
        pytest.fail("the body must not run")
    assert folder.exists() and NodeSettings.role() == "primary"


def test_a_service_that_does_not_stop_is_an_error(monkeypatch, tmp_path):
    note = tmp_path / "stopped"
    unit = AccountsService.unit_dir() / UNIT
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text("[Service]\n")
    monkeypatch.setattr("shutil.which", lambda name: f"/usr/bin/{name}")
    answers = {"is-active": 0, "stop": 1}
    monkeypatch.setattr(
        AccountsService, "systemctl", classmethod(lambda cls, verb, *_: answers[verb])
    )
    with pytest.raises(OSError, match="did not stop"):
        AccountsService.pause(note)
    assert not note.exists()
    answers["stop"] = 0
    assert AccountsService.pause(note) is True and note.exists()
    note.unlink()
    answers["is-active"] = 3
    assert AccountsService.pause(note) is False and not note.exists()


def test_a_stopped_service_is_started_again_in_its_new_role(monkeypatch, service):
    _primary()
    order = []
    resume = AccountsService.resume
    monkeypatch.setattr(
        AccountsService,
        "resume",
        classmethod(lambda cls: order.append(NodeSettings.role()) or resume()),
    )
    with ClusterArchive.lock(), ClusterArchive.aside("join"):
        assert not service.exists()
        NodeSettings.set_pinned_primary(NEW_PRIMARY)
    assert order == ["secondary"] and service.exists()


def test_the_service_waits_while_the_accounts_are_not_back(service):
    """It would make new, empty accounts in their place."""
    _primary()
    place = AccountsStore.default_path().parent
    with (
        pytest.raises(ClusterArchiveError, match="exists again"),
        ClusterArchive.lock(),
        ClusterArchive.aside("join"),
    ):
        place.mkdir()
    assert not service.exists()
    place.rmdir()
    assert ClusterArchive.recover() is True
    assert service.exists() and AccountsStore.default_path().exists()


def test_no_new_accounts_are_made_while_the_old_ones_are_aside(service, capsys):
    """Neither by the service while the join runs, nor by a command after the join was killed."""
    _primary()
    path = AccountsStore.default_path()
    with ClusterArchive.lock(), ClusterArchive.aside("join") as kept:
        assert AccountsService.main([]) == 1
        assert "changes its cluster" in capsys.readouterr().err
        with pytest.raises(AccountsError, match=kept.name):
            AccountsStore()
        assert _cli("user", "add", "eve") == 1
        assert not path.parent.exists()
    assert [user["username"] for user in ClusterArchive.users_in(path.parent)] == ["ada"]


def test_a_service_that_does_not_start_is_tried_again_by_the_next_command(monkeypatch, service):
    _primary()
    start = AccountsService.resume
    monkeypatch.setattr(AccountsService, "resume", classmethod(lambda cls: False))
    with ClusterArchive.lock(), ClusterArchive.aside("join"):
        NodeSettings.set_pinned_primary(NEW_PRIMARY)
    assert not service.exists()
    monkeypatch.setattr(AccountsService, "resume", start)
    ClusterArchive.recover()
    assert service.exists()


def test_joining_asks_before_anything_and_no_changes_nothing(terminal, monkeypatch, capsys):
    _primary()
    monkeypatch.setattr("builtins.input", lambda _: "")
    monkeypatch.setattr(SecondaryPairing, "run", lambda **_: pytest.fail("a request was sent"))
    assert _cli("join", "primary.example") == 0
    said = capsys.readouterr().out
    assert "(ada)" in said and "nothing is deleted" in said and "Nothing was changed." in said
    assert NodeSettings.role() == "primary"


def test_a_node_and_a_primary_with_nodes_are_refused(terminal, monkeypatch, capsys):
    _primary()
    monkeypatch.setattr(
        NodePairing, "on_record", classmethod(lambda cls: [{"node": "n-1", "name": "attic"}])
    )
    assert _cli("join", "--yes") == 1
    assert "primary of attic" in capsys.readouterr().out
    NodeSettings.set_pinned_primary(OLD_PRIMARY)
    monkeypatch.setattr(NodeSettings, "primary_name", classmethod(lambda cls: "old box"))
    assert _cli("join", "--yes") == 1
    said = capsys.readouterr().out
    assert "already a node of old box" in said
    assert f"`ragon-admin node remove {NodeIdentity.read()}`" in said  # tracker #1559


def test_joining_needs_a_terminal_and_linux(terminal, monkeypatch, capsys):
    _primary()
    monkeypatch.setattr(SecondaryPairing, "_open", lambda *_: pytest.fail("a request was sent"))
    monkeypatch.setattr(sys.stdin, "isatty", lambda: False)
    assert _cli("join", "primary.example", "--yes") == 1
    assert "Open a terminal" in capsys.readouterr().out
    monkeypatch.setattr(sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr("dreamference.node.cluster_join.sys.platform", "darwin")
    assert _cli("join", "primary.example", "--yes") == 1
    assert "needs Linux" in capsys.readouterr().out
    assert NodeSettings.role() == "primary"


@pytest.mark.parametrize("made_by", [None, OLD_PRIMARY])
def test_without_the_switch_only_an_own_open_request_opens_the_pairing(made_by, capsys):
    own = NodeIdentity.ensure()
    probe = PAIRING_PROBE_PREFIX + "0" * 16

    def record(node_id):
        fields = ("primary.example", 8080, NEW_PRIMARY, "AA", node_id, "r", "s", KEY, KEY, "ada")
        SecondaryPairingRecord(*fields).save()

    def complete():
        sent = []
        PairingCompletion(NEW_PRIMARY, lambda *args, **_: sent.append(args) or (503, {})).complete(
            request_id="r", receipt="s", public_key=KEY, host_key=KEY, ssh_user="ada"
        )
        return NodeSettings.path().with_name("pairing-completion.lock").exists()

    config = ConfigPathResolver.user_path()
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[features]\nnode_pairing_v2 = false\n")
    if made_by:  # what a machine that was set up again finds
        record(made_by)
    assert NodeServe.serve(INFO_OPERATION, probe) == 2 and not complete()
    record(own)
    capsys.readouterr()
    assert NodeServe.serve(INFO_OPERATION, probe) == 0 and own in capsys.readouterr().out
    with suppress(Exception):
        complete()
    assert NodeSettings.path().with_name("pairing-completion.lock").exists()
