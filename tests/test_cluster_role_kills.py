"""`node join`, `become-primary` and `archive export`, killed before every change they make.

The command runs in a process of its own that ends, as `kill -9` ends it, before its first change to
a file, then before its second, and so on. Each time the command then runs again, and the machine
has to be what an undisturbed run makes of it (tracker #1115).
"""

import json
import os
import shutil
import sys
import tarfile
import traceback
from contextlib import closing
from pathlib import Path

import pytest
from argon2 import PasswordHasher

from dreamference.accounts.accounts_enterprise_recheck_runner import (
    AccountsEnterpriseRecheckRunner,
)
from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node.cluster_archive import STOPPED_NOTE, ClusterArchive
from dreamference.node.cluster_join import ClusterJoin
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_role import ClusterRole
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.node.secondary_pairing import SecondaryPairing
from dreamference.node.service_key import ServiceKey
from tests.test_cluster_role import (  # noqa: F401 - fixtures
    NEW_PRIMARY,
    OLD_KEY,
    OWN_LINE,
    REQUEST,
    _cli,
    _node,
    _primary,
    _tree,
    machine,
    service,
    terminal,
)

pytestmark = pytest.mark.skipif(not sys.platform.startswith("linux"), reason="needs fork")

KILLED = 9
CHANGES = {"os.rename", "os.link", "os.remove", "os.mkdir", "os.rmdir", "os.chmod"}
MOST_CHANGES = 200


def _run_until(step, home, command):
    """Runs the command in a child that dies before its change number `step`; True when it did."""
    child = os.fork()
    if child:
        code = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
        assert code in (0, KILLED), f"the command failed (step {step})"
        return code == KILLED
    left = step

    def watch(event, args):
        nonlocal left
        writes = (
            event == "open" and isinstance(args[2], int) and args[2] & (os.O_WRONLY | os.O_RDWR)
        )
        if (event in CHANGES or writes) and str(args[0]).startswith(home):
            left -= 1
            if left == 0:
                os._exit(KILLED)

    try:
        sys.addaudithook(watch)
        os._exit(0 if command() == 0 else 1)
    except BaseException:  # noqa: BLE001 - nothing of the test may go on in the child
        traceback.print_exc()
        os._exit(1)


def _each_kill(tmp_path, command, check, between=lambda: None):
    """Kills the command before each of its changes, runs it again and checks the machine.

    `between` is what happens on the machine before the command runs again.
    """
    home = Path.home()
    start = tmp_path / "start"
    shutil.copytree(home, start, symlinks=True)
    for step in range(1, MOST_CHANGES):
        killed = _run_until(step, str(home), command)
        try:
            if killed:
                between()
                assert command() == 0
            check()
        except BaseException as error:
            error.add_note(f"killed before change {step}")
            raise
        if not killed:
            return step - 1
        shutil.rmtree(home)
        shutil.copytree(start, home, symlinks=True)
    pytest.fail("the command never ended")


def _people(store):
    return [user for user in store.list_users() if not user["service"]]


def _nothing_left_over():
    kept = [path for path in ClusterArchive.folder().iterdir() if path.name != ".lock"]
    assert kept == ClusterArchive.archives(), "a note or a half-made archive is left"
    for folder in kept:
        assert not list(folder.glob(".manifest-*"))


def _join_finishes(monkeypatch):
    """Lets a join run to its end without another machine: approved, and this one follows it."""

    def finish(cls, call, record, *, quiet=False):
        assert not NodeSettings.auth_primary()
        NodeSettings.set_pinned_primary(NEW_PRIMARY)
        ServiceKey.write(OLD_KEY)  # what the primary gives its new node
        ClusterName.remember("lab")
        return 0

    monkeypatch.setattr(SecondaryPairing, "_finish", classmethod(finish))
    monkeypatch.setattr(
        SecondaryPairing, "run", classmethod(lambda cls, **_: cls._finish(None, REQUEST))
    )


def test_a_join_killed_anywhere_ends_as_a_node_with_its_accounts_archived(
    terminal,  # noqa: F811
    service,  # noqa: F811
    tmp_path,
    monkeypatch,
):
    folder = _primary()
    data = folder.parents[1]
    accounts, users = _tree(data / "accounts"), _tree(data / "users")
    _join_finishes(monkeypatch)

    def check():
        assert NodeSettings.pinned_primary() == NEW_PRIMARY and not NodeSettings.auth_primary()
        assert service.exists(), "nobody can sign in: the accounts service is stopped"
        assert ServiceKey.read() == OLD_KEY and ClusterName.remembered() == "lab"
        (kept,) = ClusterArchive.archives()
        assert json.loads((kept / "manifest.json").read_text())["state"] == "kept"
        assert _tree(kept / "users") == users
        assert {**accounts, **_tree(kept / "accounts")} == _tree(kept / "accounts")
        assert not (data / "accounts").exists() and not (data / "users").exists()
        _nothing_left_over()

    assert _each_kill(tmp_path, lambda: ClusterJoin.join(yes=True), check) > 10


class _Served:
    """The accounts service's HTTP server, which ends at once."""

    server_address = ("127.0.0.1", 0)

    def serve_forever(self):
        pass

    def server_close(self):
        pass


def test_a_join_cut_by_a_reboot_anywhere_keeps_its_users(
    terminal,  # noqa: F811
    service,  # noqa: F811
    tmp_path,
    monkeypatch,
):
    """The enabled accounts service starts at boot, before anybody runs the join again."""
    monkeypatch.setattr(
        AccountsStore, "_hasher", PasswordHasher(time_cost=1, memory_cost=8, parallelism=1)
    )
    users = _tree(_primary().parent)
    _join_finishes(monkeypatch)
    served = []

    def server(cls, oauth, port):
        people = getattr(oauth, "store", None)
        served.append(people and [one["username"] for one in _people(people)])
        return _Served()

    monkeypatch.setattr(AccountsService, "server", classmethod(server))
    # The new primary is on no network here.
    monkeypatch.setattr(AccountsService, "build_secondary", classmethod(lambda cls, url: url))
    monkeypatch.setattr(AccountsEnterpriseRecheckRunner, "start", lambda self: None)

    def boot():
        service.write_text("")  # systemd starts the enabled unit, whatever was stopped before
        assert AccountsService.main([]) == 0
        assert not (ClusterArchive.folder() / STOPPED_NOTE).exists(), "it runs again"
        # Its own users until the machine follows the new primary, then nobody of its own.
        assert served[-1] == (None if NodeSettings.pinned_primary() else ["ada"])
        assert (NodeSettings.pinned_primary() == NEW_PRIMARY) != NodeSettings.auth_primary()

    def check():
        assert NodeSettings.pinned_primary() == NEW_PRIMARY and service.exists()
        (kept,) = ClusterArchive.archives()
        assert [one["username"] for one in ClusterArchive.users_in(kept / "accounts")] == ["ada"]
        assert _tree(kept / "users") == users
        assert not AccountsStore.default_path().parent.exists()
        _nothing_left_over()

    assert _each_kill(tmp_path, lambda: ClusterJoin.join(yes=True), check, boot) > 10


def test_become_primary_killed_anywhere_ends_as_a_whole_primary(
    service,  # noqa: F811
    tmp_path,
    monkeypatch,
):
    # The strength of a hash is not what this is about, and it takes a second in every run.
    monkeypatch.setattr(
        AccountsStore, "_hasher", PasswordHasher(time_cost=1, memory_cost=8, parallelism=1)
    )
    _primary("former")
    _node()
    advertised = Path.home() / "advertised"

    def advertise(cls):
        advertised.write_text(NodeSettings.role())

    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(advertise))

    def check():
        assert NodeSettings.role() == "primary" and ClusterName.label() == "lab"
        assert ClusterName.remembered() is None
        assert advertised.read_text() == "primary", "no other machine finds this primary"
        assert ServiceKey.read() not in (None, OLD_KEY), "this machine cannot use its own models"
        assert service.exists()
        assert NodeServe.authorized_keys().read_text() == OWN_LINE + "\n"
        store = AccountsStore()
        with closing(store.db):
            assert _people(store) == []
        (kept,) = ClusterArchive.archives()
        assert [one["username"] for one in ClusterArchive.users_in(kept / "accounts")] == ["former"]
        _nothing_left_over()

    assert _each_kill(tmp_path, lambda: ClusterRole.become_primary(yes=True), check) > 15


def test_an_export_killed_anywhere_can_be_repeated_to_the_same_file(tmp_path, monkeypatch):
    folder = _primary()
    with ClusterArchive.aside("join"):
        NodeSettings.set_pinned_primary(NEW_PRIMARY)
    out = Path.home() / "export.tar.gz"

    def export():
        # A file under its final name is whole, also right after the kill.
        return 0 if out.exists() else _cli("archive", "export", "--out", str(out))

    def check():
        with tarfile.open(out) as tar:
            assert f"users/{folder.name}/notes.txt" in tar.getnames()
            assert len(json.load(tar.extractfile("users.json"))["users"]) == 1
        _nothing_left_over()

    assert _each_kill(tmp_path, export, check) >= 3
