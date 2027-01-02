"""The primary's backup restored on another machine (FRONTDOOR R37, R38; A47, A74, A75).

Each machine is a home folder and an authority folder of its own, with the real root helper's
script and the real `openssl`; the first machine is deleted before the second one calls a node.
The node is another process with its own home, and nothing in it changes between the two.
"""

import base64
import errno
import json
import os
import shutil
import sqlite3
import stat
import sys
import tarfile
import tempfile
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.accounts.accounts_enterprise_secret_box import SECRET_KEY_FILE
from dreamference.accounts.accounts_key_set import AccountsKeySet
from dreamference.admin import backup_folders, sealed_file
from dreamference.admin.backup_authority import NOT_SET, OTHER_PASSPHRASE, BackupAuthority
from dreamference.admin.backup_error import BackupError
from dreamference.admin.backup_folders import BackupFolders
from dreamference.admin.backup_identity import BackupIdentity
from dreamference.admin.backups import ENTERPRISE_KEY, AdminBackups
from dreamference.node import emergency
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.node.node_settings import NodeSettings
from dreamference.node.old_way_nodes import OldWayNodes
from tests.test_accounts_enterprise import Node, assert_company_sign_in

# The fixtures and helpers of a cluster in one process per machine.
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    Authority,
    authority,
    nodes,
    port,
    primary,
    pytestmark,
)

PASS = "correct horse battery"
OTHER_PASS = "another long passphrase"
SESSION = "sessions/2026/12/01/rollout-a.jsonl"
RESULT = "ask/01a131ad/result.md"
SSH_KEY = b"-----BEGIN OPENSSH PRIVATE KEY-----\nthe pairing key\n"
MOUNT = "nfs://nas/backups"


class Machine:
    """One machine: its home, its authority, and the share both machines mount."""

    def __init__(self, home: Path, root: Authority, share: Path, monkeypatch):
        self.home, self.root, self.share = home, root, share
        self.monkeypatch = monkeypatch
        (home / ".config/dreamference").mkdir(parents=True, exist_ok=True)

    def use(self):
        """Makes this process run on this machine from now on."""
        self.monkeypatch.setenv("HOME", str(self.home))
        self.monkeypatch.setattr(ClusterAuthority, "helper", self.root.helper)
        return self

    @property
    def backups(self):
        return AdminBackups(
            is_mount=lambda path: path.name == "nas",
            mount_source=lambda _path: MOUNT,
            clock=lambda: datetime.now(UTC),
            systemctl=lambda _arguments: 0,
        )

    def settings(self, text=""):
        roots = json.dumps(str(self.share))
        path = self.home / ".config/dreamference/config.toml"
        path.write_text(f"[admin]\nbackup_roots = [{roots}]\n{text}")

    def files(self):
        return b"".join(p.read_bytes() for p in sorted(self.home.rglob("*")) if p.is_file())


@pytest.fixture
def first(primary, authority, nodes, tmp_path, monkeypatch):  # noqa: F811
    """The primary, with one account, a setting, users' folders and two paired nodes."""
    # Whoever else has an account on the machine the tests run on.
    monkeypatch.setattr(backup_folders, "OTHER_HOMES", str(tmp_path / "no-other-homes"))
    share = tmp_path / "share"
    (share / "nas").mkdir(parents=True)
    machine = Machine(Path.home(), authority, share, monkeypatch)
    machine.settings('kept = "a setting"\n')
    accounts = machine.backups.accounts_path
    accounts.parent.mkdir(parents=True, exist_ok=True)
    # A table of its own: this release owns the name `people` in an accounts store.
    with sqlite3.connect(accounts) as store:
        store.execute("create table kept_rows (name text)")
        store.execute("insert into kept_rows values ('alice')")
    store.close()
    for name, text in ((SESSION, "one session\n"), (RESULT, "one result\n")):
        path = machine.home / ".ragon" / name
        path.parent.mkdir(parents=True)
        path.write_text(text)
    key = machine.home / ".ssh/ragon-node_ed25519"
    key.parent.mkdir(mode=0o700, exist_ok=True)
    key.write_bytes(SSH_KEY)
    for node in (NODE, OTHER):
        NodePairing._save(nodes[node].record)
        assert NodeCertificate.ensure(nodes[node].record) == ""
    return machine


@pytest.fixture
def second(first, tmp_path, monkeypatch):
    """Another machine, freshly set up: an id and an authority of its own, no nodes."""
    machine = Machine(
        tmp_path / "second", Authority(tmp_path / "second-root"), first.share, monkeypatch
    )
    machine.settings()
    machine.use()
    NodeIdentity.ensure()
    NodeSettings.set_self_primary()
    NodeCertificate.ensure_primary()
    first.use()
    return machine


def back_up(machine):
    machine.backups.set_destination("nas", PASS)
    done = machine.backups.run()
    assert done["ok"], done
    return done["fields"]["file"], done["summary"]


def test_company_sign_in_after_restore_on_a_fresh_primary(first, second, capfd):
    node = Node(first.backups.accounts_path)
    node.pass_test()
    user = node.link()
    assert_company_sign_in(node, user)
    node.store.db.close()
    name, _ = back_up(first)

    second.use()
    answer = second.backups.restore(name, PASS, destination="nas")
    node.path = second.backups.accounts_path
    node.restart()
    try:
        assert_company_sign_in(node, user)
    finally:
        node.store.db.close()

    assert "Company sign-in setup was carried over." in answer["summary"]
    output = capfd.readouterr()
    key_path = node.path.with_name(SECRET_KEY_FILE)
    encrypted_backup = (first.share / "nas" / name).read_bytes()
    if node.secret in repr((answer, output, node.logs, node.answers)):
        pytest.fail("The company sign-in credential escaped to output.")
    if node.secret.encode() in second.files() or node.secret.encode() in encrypted_backup:
        pytest.fail("The company sign-in credential escaped to disk.")
    if base64.b64encode(key_path.read_bytes()) in encrypted_backup:
        pytest.fail("The company sign-in key escaped the encrypted backup payload.")
    assert stat.S_IMODE(key_path.stat().st_mode) == 0o600


def test_an_old_backup_asks_to_set_up_company_sign_in_again(first, second, monkeypatch):
    node = Node(first.backups.accounts_path)
    node.pass_test()
    user = node.link()
    node.store.db.close()
    collect = AdminBackups.collect

    def collect_without_enterprise_key(backups):
        sections = collect(backups)
        del sections[ENTERPRISE_KEY]
        return sections

    monkeypatch.setattr(AdminBackups, "collect", collect_without_enterprise_key)
    name, _ = back_up(first)

    second.use()
    answer = second.backups.restore(name, PASS, destination="nas")
    assert "Set up company sign-in again." in answer["summary"]
    assert "Company sign-in setup was carried over." not in answer["summary"]
    assert not second.backups.accounts_path.with_name(SECRET_KEY_FILE).exists()
    node.path = second.backups.accounts_path
    node.restart()
    try:
        assert node.store.read_active_user(node.path, user["user_id"])["username"] == "alice"
    finally:
        node.store.db.close()


def test_restore_rolls_back_the_company_key_if_the_account_copy_fails(first, second, monkeypatch):
    source = Node(first.backups.accounts_path)
    source.pass_test()
    source.store.db.close()
    name, _ = back_up(first)

    second.use()
    target = Node(second.backups.accounts_path)
    target.pass_test()
    user = target.link()
    target.store.db.close()
    key_path = target.path.with_name(SECRET_KEY_FILE)
    old_key = key_path.read_bytes()
    connect = sqlite3.connect

    def fail_copy(path, *args, **kwargs):
        if path == target.path:
            if key_path.read_bytes() == old_key:
                pytest.fail("The restore reached SQLite before installing the replacement key.")
            raise sqlite3.OperationalError("test copy failure")
        return connect(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(sqlite3, "connect", fail_copy)
        with pytest.raises(BackupError):
            second.backups.restore(name, PASS, destination="nas")
    if key_path.read_bytes() != old_key:
        pytest.fail("The failed account copy left the replacement key installed.")
    target.restart()
    try:
        assert_company_sign_in(target, user)
    finally:
        target.store.db.close()


def test_a_failed_restore_puts_the_company_key_back_on_a_full_disk(first, second, monkeypatch):
    # The incoming key still fits; the account copy fills the disk, and nothing new fits then.
    source = Node(first.backups.accounts_path)
    source.pass_test()
    source.store.db.close()
    name, _ = back_up(first)

    second.use()
    target = Node(second.backups.accounts_path)
    target.pass_test()
    user = target.link()
    target.store.db.close()
    key_path = target.path.with_name(SECRET_KEY_FILE)
    old_key = key_path.read_bytes()
    names = sorted(path.name for path in key_path.parent.iterdir())
    connect = sqlite3.connect
    replaced = []

    def fills_the_disk(path, *args, **kwargs):
        if path == target.path:
            replaced.append(key_path.read_bytes() != old_key)
            raise sqlite3.OperationalError("database or disk is full")
        return connect(path, *args, **kwargs)

    def no_room(make):
        def makes(*args, **kwargs):
            if replaced and Path(kwargs.get("dir") or tempfile.gettempdir()) == key_path.parent:
                raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))
            return make(*args, **kwargs)

        return makes

    with monkeypatch.context() as patch:
        patch.setattr(sqlite3, "connect", fills_the_disk)
        patch.setattr(tempfile, "mkstemp", no_room(tempfile.mkstemp))
        patch.setattr(tempfile, "mkdtemp", no_room(tempfile.mkdtemp))
        with pytest.raises((BackupError, OSError)):
            second.backups.restore(name, PASS, destination="nas")

    assert replaced == [True]
    kept = key_path.read_bytes() == old_key  # a failure prints no key
    assert kept, "the old company key is gone"
    assert sorted(path.name for path in key_path.parent.iterdir()) == names
    target.restart()
    try:
        assert_company_sign_in(target, user)
    finally:
        target.store.db.close()


def lose(machine):
    """The machine is gone, its authority too."""
    shutil.rmtree(machine.home)
    shutil.rmtree(machine.root.state)


def test_a_paired_node_accepts_the_primary_restored_on_another_machine(first, second, nodes, port):  # noqa: F811
    identity = NodeIdentity.read()
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")
    pinned = nodes[NODE].pin.read_bytes()
    name, summary = back_up(first)
    # The node was given a new certificate that the backup does not know.
    assert NodeCertificate.ensure(nodes[NODE].record, replace=True) == ""
    assert "Not in this backup" not in summary

    # After the backup: several revocations, so the nodes hold a much newer list than the backup.
    for _ in range(5):
        ClusterAuthority.revoke_node(OTHER)
    assert NodeCertificate.ensure(nodes[NODE].record) == ""
    held = NodeCertificate._list_number((nodes[NODE].folder / "trust.pem").read_text())
    shutil.copy(ClusterTls.directory() / "primary.pem", second.home / "old-primary.pem")
    lose(first)

    second.use()
    own_id = NodeIdentity.read()
    assert port.call(ClusterTls.primary_client_context())[0] is None, "a stranger to the node"
    done = second.backups.restore(name, PASS, destination="nas")
    assert done["fields"]["restored"] == [
        "accounts", "settings", "identity", "folders", "authority",
    ]  # fmt: skip
    assert "Not restored" not in done["summary"] and "have not got" not in done["summary"]

    with sqlite3.connect(second.backups.accounts_path) as store:
        assert store.execute("select name from kept_rows").fetchall() == [("alice",)]
    store.close()
    assert 'kept = "a setting"' in second.backups.settings_path.read_text()
    assert (second.home / ".ragon" / SESSION).read_text() == "one session\n"
    assert (second.home / ".ragon" / RESULT).read_text() == "one result\n"
    key = second.home / ".ssh/ragon-node_ed25519"
    assert key.read_bytes() == SSH_KEY and stat.S_IMODE(key.stat().st_mode) == 0o600
    assert NodeIdentity.read() == identity
    assert {record["node"] for record in NodePairing.paired()} == {NODE, OTHER}

    # The node was not touched: it takes the restored primary's signature, list and certificate.
    assert nodes[NODE].pin.read_bytes() == pinned
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")
    now = NodeCertificate._list_number((nodes[NODE].folder / "trust.pem").read_text())
    assert now > held
    # The lost machine's certificate no longer opens anything.
    context = ClusterTls.primary_client_context()
    context.load_cert_chain(second.home / "old-primary.pem")
    read, said = port.call(context)
    assert read is None and "revoked" in said.lower()
    # What that machine was given after the backup cannot be revoked, and the result says so.
    assert "cannot be revoked and stay valid until they end, a node's also after" in done["summary"]
    assert "A node that was removed after it is accepted again: remove it again." in done["summary"]
    # Nothing this machine had was deleted.
    (aside,) = (second.home / ".local/share/dreamference/replaced").iterdir()
    assert (aside / ".config/dreamference/node-id").read_text().strip() == own_id
    assert str(aside) in done["summary"]
    # The node's certificate is one the restored authority knows, so it can be revoked.
    ClusterAuthority.revoke_node(NODE)
    assert port.call(ClusterTls.primary_client_context())[0] is None
    # And its own next backup needs no passphrase.
    assert "Not in this backup" not in second.backups.run()["summary"]


def test_restore_refreshes_the_installed_primary_discovery_identity(
    first, second, tmp_path, monkeypatch
):
    restored_id = NodeIdentity.read()
    name, _ = back_up(first)
    second.use()
    replacement_id = NodeIdentity.read()
    if not replacement_id or not restored_id or replacement_id == restored_id:
        pytest.fail("the fixture did not create two distinct node identities")
    service = tmp_path / "ragon-node.service"
    service.write_text(
        NodeServiceFile.render(8123, replacement_id, "0.9.13", web_port=8432, auth_primary=True),
        encoding="utf-8",
    )
    monkeypatch.setattr(NodeServiceFile, "service_path", service)

    done = second.backups.restore(name, PASS, destination="nas")
    if "identity" not in done["fields"]["restored"] or NodeIdentity.read() != restored_id:
        pytest.fail("the fixture did not restore the primary identity")
    NodeAdvertiser.on_server_ready()
    published = NodeServiceFile.read()
    if not published or published.get("state") != "ready":
        pytest.fail(f"the fixture did not publish the ready service: {published}")
    assert published["node"] == restored_id, "ready discovery still advertises the replaced ID"
    assert published["auth"] == "primary"
    assert (published["port"], published["web"]) == ("8123", "8432")


@pytest.mark.parametrize("blocked", ["advert", "invalid-advert", "node-id", "missing-id"])
def test_restore_discovery_failure_keeps_the_restore_pending(
    first, second, tmp_path, monkeypatch, blocked
):
    restored_id = NodeIdentity.read()
    name, _ = back_up(first)
    second.use()
    replacement_id = NodeIdentity.read()
    assert restored_id and replacement_id and restored_id != replacement_id
    service = tmp_path / "ragon-node.service"
    text = NodeServiceFile.render(8123, replacement_id, "0.9.13", auth_primary=True)
    service.write_text(text, encoding="utf-8")
    monkeypatch.setattr(NodeServiceFile, "service_path", service)
    identity = NodeIdentity.path()
    read_text = Path.read_text

    def blocked_read(path, *args, **kwargs):
        if (blocked == "advert" and path == service) or (blocked == "node-id" and path == identity):
            raise PermissionError(path.name)
        if blocked == "missing-id" and path == identity:
            raise FileNotFoundError(path.name)
        return read_text(path, *args, **kwargs)

    if blocked == "invalid-advert":
        service.write_text("invalid service record", encoding="utf-8")
    with monkeypatch.context() as patch:
        patch.setattr(Path, "read_text", blocked_read)
        with pytest.raises(BackupError, match="Could not refresh discovery"):
            second.backups.restore(name, PASS, destination="nas")

    assert second.backups._due(restored_id)
    if blocked != "invalid-advert":
        assert NodeServiceFile.read()["node"] == replacement_id
    else:
        service.write_text(text, encoding="utf-8")

    assert "identity" in second.backups.restore(name, PASS, destination="nas")["fields"]["restored"]
    assert NodeServiceFile.read()["node"] == restored_id
    assert not second.backups._due(restored_id)


def test_the_authoritys_key_is_never_readable_outside_its_folder(first, capfd):
    name, summary = back_up(first)
    secret = "".join((first.root.ca / "ca.key").read_text().splitlines()[1:-1]).encode()
    assert len(secret) > 100
    sections = first.backups.open((first.share / "nas" / name).read_bytes(), None)
    said = "".join(capfd.readouterr()) + summary
    everything = [*sections.values(), first.files(), said.encode()]
    for place in everything:
        flat = place.replace(b"\n", b"")
        assert secret not in flat and PASS.encode() not in flat
    # The key that this machine keeps for its backups does not open it either.
    held, _salt = first.backups.held_key()
    with pytest.raises(BackupError):
        BackupAuthority.check(sections["authority"], held.hex())
    assert stat.S_IMODE((first.root.ca / "ca.key").stat().st_mode) == 0o600


def test_the_helper_seals_to_no_other_key_than_the_first(first):
    back_up(first)
    kept = (first.root.ca / "backup.pem").read_bytes()
    own = BackupAuthority._certificate(OTHER_PASS, os.urandom(16))
    refused = first.root.run("backup-key", request=own)
    assert refused.returncode == 1 and "another backup passphrase" in refused.stderr
    assert (first.root.ca / "backup.pem").read_bytes() == kept
    # So a changed passphrase is said, and the authority is not in a backup it would not open.
    said = first.backups.set_destination("nas", OTHER_PASS)["summary"]
    assert OTHER_PASSPHRASE in said
    done = first.backups.run()
    assert OTHER_PASSPHRASE in done["summary"]
    blob = (first.share / "nas" / done["fields"]["file"]).read_bytes()
    assert "authority" not in first.backups.open(blob, OTHER_PASS)
    assert "Not in this backup" not in first.backups.set_destination("nas", PASS)["summary"]
    assert "Not in this backup" not in first.backups.run()["summary"]
    # Real root removes the first key; from then on the new passphrase counts.
    (first.root.ca / "backup.pem").unlink()
    assert NOT_SET in first.backups.run()["summary"]
    assert "Not in this backup" not in first.backups.set_destination("nas", OTHER_PASS)["summary"]
    done = first.backups.run()
    blob = (first.share / "nas" / done["fields"]["file"]).read_bytes()
    sealed = first.backups.open(blob, OTHER_PASS)["authority"]
    assert BackupAuthority.check(sealed, OTHER_PASS)


def test_a_wrong_or_missing_passphrase_changes_nothing(first, second):
    name, _ = back_up(first)
    second.use()
    before, trust = second.files(), (second.root.ca / "ca.pem").read_bytes()
    for passphrase in (None, OTHER_PASS):
        with pytest.raises(BackupError):
            second.backups.restore(name, passphrase, destination="nas")
    assert second.files() == before and (second.root.ca / "ca.pem").read_bytes() == trust


def test_an_authority_that_nodes_depend_on_is_never_replaced(first, second):
    name, _ = back_up(first)
    second.use()
    request = NodeCertificateRequest()
    assert second.root.run("sign-node", OTHER, request=request).returncode == 0
    before, trust = second.files(), (second.root.ca / "ca.pem").read_bytes()
    with pytest.raises(BackupError, match="given certificates to nodes"):
        second.backups.restore(name, PASS, destination="nas")
    assert second.files() == before and (second.root.ca / "ca.pem").read_bytes() == trust


def NodeCertificateRequest():  # noqa: N802 - reads as the thing it makes
    from dreamference.node.node_certificate_receiver import NodeCertificateReceiver

    return NodeCertificateReceiver.request_for(NodeCertificateReceiver.new_key())


@pytest.mark.parametrize("role", ["follower", "own nodes"])
def test_a_machine_in_another_cluster_keeps_its_identity(first, second, nodes, role):  # noqa: F811
    name, _ = back_up(first)
    second.use()
    own, trust = NodeIdentity.read(), (second.root.ca / "ca.pem").read_bytes()
    if role == "follower":
        NodeSettings.set_pinned_primary(OTHER)
    else:
        NodePairing._save(nodes[OTHER].record)
    done = second.backups.restore(name, PASS, destination="nas")
    assert done["fields"]["restored"] == ["accounts", "settings", "folders"]
    assert "Not restored: the pairing with its nodes" in done["summary"]
    assert NodeIdentity.read() == own and (second.root.ca / "ca.pem").read_bytes() == trust


def test_a_restore_on_the_same_machine_keeps_later_revocations_and_files(first):
    name, _ = back_up(first)
    ClusterAuthority.revoke_node(OTHER)
    index = (first.root.ca / "index.txt").read_bytes()
    session = first.home / ".ragon" / SESSION
    session.write_text("one session, and more since\n")
    done = first.backups.restore(name, None)
    assert "authority" not in done["fields"]["restored"]
    assert (first.root.ca / "index.txt").read_bytes() == index
    assert session.read_text() == "one session, and more since\n"
    assert "2 files in the users' folders were there already" in done["summary"]


def test_a_restore_on_the_same_machine_keeps_its_keys_and_its_nodes(first, nodes):  # noqa: F811
    accounts = first.backups.accounts_path.parent
    key, coming = accounts / "signing-key.pem", accounts / "signing-key-next.pem"
    known = first.home / ".ssh/ragon-node_ed25519"
    lost = first.home / ".config/dreamference/service-key"
    lost.write_text("the service key")
    key.write_text("the signing key")
    name, _ = back_up(first)
    key.write_text("a key made after the backup")
    coming.write_text("the next key, made after the backup")
    known.write_text("a pairing key made after the backup")
    lost.unlink()
    NodePairing.record_path(OTHER).unlink()  # this node was removed after the backup
    done = first.backups.restore(name, PASS)
    assert "identity" in done["fields"]["restored"] and "were moved" not in done["summary"]
    assert key.read_text() == "a key made after the backup"
    assert coming.read_text() == "the next key, made after the backup"
    assert known.read_text() == "a pairing key made after the backup"
    assert [record["node"] for record in NodePairing.paired()] == [NODE]
    assert lost.read_text() == "the service key"


def test_a_staged_next_key_stays_when_the_current_one_is_lost(first):
    accounts = first.backups.accounts_path.parent
    keys = AccountsKeySet(accounts / "signing-key.pem")
    lost = keys.current_path.read_bytes()
    name, _ = back_up(first)
    keys.rotate_now()  # after the backup
    staged, times = accounts / "signing-key-next.pem", accounts / "signing-keys.json"
    before = staged.read_bytes(), times.read_bytes()
    keys.current_path.unlink()
    done = first.backups.restore(name, PASS)
    assert (staged.read_bytes(), times.read_bytes()) == before and "were moved" not in done[
        "summary"
    ]
    assert keys.current_path.read_bytes() == lost
    found = AccountsKeySet(keys.current_path)
    found.sync()
    assert set(found.keys) == set(keys.keys) and found.current_kid == keys.current_kid


@pytest.mark.parametrize("place", ["nas", None])
@pytest.mark.parametrize("other_nas", [False, True])
@pytest.mark.parametrize("stop", ["folders", "identity", "authority"])
def test_a_retry_finds_the_backup_when_the_restored_settings_hide_its_share(
    first, second, monkeypatch, stop, other_nas, place
):
    """The new machine mounts the share under a root of its own, the old settings name another."""
    name, _ = back_up(first)
    elsewhere = second.home.parent / "elsewhere"
    shutil.copytree(first.share / "nas", elsewhere / "nas")
    shutil.rmtree(first.share)
    if other_nas:  # a share of the same name under the old machine's root
        (first.share / "nas").mkdir(parents=True)
    lose(first)
    second.share = elsewhere
    second.settings()
    second.use()
    if place is None:  # chosen in Admin before, as its picker of backups needs
        second.backups.set_destination("nas", PASS)
    appliers = AdminBackups._primary_appliers

    def stopping(self, *arguments):
        def stopped(_data):
            raise KeyboardInterrupt

        return {**appliers(self, *arguments), stop: stopped}

    with monkeypatch.context() as patch:
        patch.setattr(AdminBackups, "_primary_appliers", stopping)
        with pytest.raises(KeyboardInterrupt):
            second.backups.restore(name, PASS, destination=place)
    assert second.backups.roots() == [first.share]
    assert name in second.backups.backups(destination=place) or (place and other_nas)
    done = second.backups.restore(name, PASS, destination=place)
    assert {"identity", "authority"} <= set(done["fields"]["restored"])
    assert {record["node"] for record in NodePairing.paired()} == {NODE, OTHER}
    if not other_nas:  # complete: the settings alone say again where backups are
        assert second.backups.destinations() == ["this-node"]


def test_a_stopped_restores_place_is_not_taken_from_another_share(first, second, monkeypatch):
    name, _ = back_up(first)
    second.use()

    def stopped(_self, _data):
        raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(AdminBackups, "_restore_accounts", stopped)
        with pytest.raises(KeyboardInterrupt):
            second.backups.restore(name, PASS, destination="nas")
    (second.home / ".config/dreamference/config.toml").write_text("")
    assert "nas" in second.backups.destinations()
    monkeypatch.setattr(f"{__name__}.MOUNT", "nfs://other/backups")
    assert "nas" not in second.backups.destinations()
    with pytest.raises(BackupError):
        second.backups.restore(name, PASS, destination="nas")


def test_a_stopped_restore_on_the_same_machine_is_finished_by_a_retry(first, monkeypatch):
    accounts = first.backups.accounts_path.parent
    (accounts / "admin-ticket").write_text("the ticket key")
    (accounts / "admin-ticket.pub").write_text("its public half")
    key = first.home / ".config/dreamference/service-key"
    key.write_text("the service key")
    name, _ = back_up(first)
    sections = first.backups.open((first.share / "nas" / name).read_bytes(), PASS)
    wanted = BackupIdentity.read(sections["identity"])
    places = {first.home / path for path in wanted}
    ClusterAuthority.revoke_node(OTHER)  # after the backup
    index = (first.root.ca / "index.txt").read_bytes()
    records = NodePairing.record_path(NODE).parent
    write, stopped_at = AdminBackups._write_private, set()

    def restore(allowed=None):
        """One restore; it is stopped at the identity's file after `allowed` ones."""
        left = iter(range(allowed or 0))

        def limited(self, path, data):
            inside = path in places
            if allowed is not None and inside and next(left, None) is None:
                stopped_at.add(path.name)
                raise KeyboardInterrupt
            return write(self, path, data)

        with monkeypatch.context() as patch:
            patch.setattr(AdminBackups, "_write_private", limited)
            try:
                return first.backups.restore(name, PASS)
            except KeyboardInterrupt:
                return None

    lost = [key, accounts / "admin-ticket", accounts / "admin-ticket.pub"]
    for allowed in range(len(lost) + len(list(records.glob("*.json")))):
        for path in lost:
            path.unlink()
        shutil.rmtree(records)
        assert restore(allowed) is None
        done = restore()
        assert "authority" not in done["fields"]["restored"]
        for path, data in wanted.items():
            assert (first.home / path).read_bytes() == data, (allowed, path)
        assert {record["node"] for record in NodePairing.paired()} == {NODE, OTHER}
        assert (first.root.ca / "index.txt").read_bytes() == index
    assert {path.name for path in lost} | {f"{NODE}.json", f"{OTHER}.json"} <= stopped_at


def test_a_retry_on_the_same_machine_brings_no_removed_node_back(first, monkeypatch):
    key = first.home / ".config/dreamference/service-key"
    key.write_text("the service key")
    name, _ = back_up(first)
    key.unlink()
    NodePairing.record_path(OTHER).unlink()  # this node was removed after the backup
    write = AdminBackups._write_private

    def stopped(self, path, data):
        if path == key:
            raise KeyboardInterrupt
        return write(self, path, data)

    with monkeypatch.context() as patch:
        patch.setattr(AdminBackups, "_write_private", stopped)
        with pytest.raises(KeyboardInterrupt):
            first.backups.restore(name, PASS)
    first.backups.restore(name, PASS)
    assert key.read_text() == "the service key"
    assert [record["node"] for record in NodePairing.paired()] == [NODE]


STEPS = [
    (NodeCertificate, "_sign_primary"),
    (NodeCertificate, "renew_all"),
    (AdminBackups, "_note_restored_authority"),
]


@pytest.mark.parametrize("step", STEPS, ids=[name for _, name in STEPS])
def test_a_restore_that_stopped_after_the_import_is_finished_by_a_retry(
    first,
    second,
    port,  # noqa: F811
    monkeypatch,
    step,
):
    name, _ = back_up(first)
    old = (ClusterTls.directory() / "primary.pem").read_bytes()
    lose(first)
    second.use()

    def stopped(*_args, **_named):
        raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(*step, stopped)
        with pytest.raises(KeyboardInterrupt):
            second.backups.restore(name, PASS, destination="nas")
    done = second.backups.restore(name, PASS, destination="nas")
    assert done["fields"]["restored"][-1] == "authority" and "stay valid" in done["summary"]
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")
    (second.home / "old-primary.pem").write_bytes(old)
    context = ClusterTls.primary_client_context()
    context.load_cert_chain(second.home / "old-primary.pem")
    assert port.call(context)[0] is None
    assert "Not in this backup" not in second.backups.run()["summary"]
    # Complete now: once more changes no certificate.
    held = (ClusterTls.directory() / "primary.pem").read_bytes()
    again = second.backups.restore(name, PASS, destination="nas")
    assert "authority" not in again["fields"]["restored"]
    assert (ClusterTls.directory() / "primary.pem").read_bytes() == held


@pytest.mark.parametrize("stopped", [False, True], ids=["at-once", "update-before-the-retry"])
def test_a_restored_primary_knows_which_nodes_still_work_the_old_way(
    first,
    second,
    nodes,  # noqa: F811
    monkeypatch,
    stopped,
):
    """One node is in the cluster, the other was paired by 0.9.11 and nobody has taken it in."""
    old = {**nodes[OTHER].record}
    NodePairing._save(old)
    (ClusterTls.directory() / "nodes" / f"{OTHER}.json").unlink()
    held = {node: (nodes[node].folder / "node.pem").read_bytes() for node in (NODE, OTHER)}
    name, _ = back_up(first)
    lose(first)
    second.use()
    if stopped:

        def killed(*_args, **_named):
            raise KeyboardInterrupt

        with monkeypatch.context() as patch:
            patch.setattr(BackupAuthority, "restore", killed)
            with pytest.raises(KeyboardInterrupt):
                second.backups.restore(name, PASS, destination="nas")
        OldWayNodes.mark()  # an update of Ragon, before anybody tries again
    second.backups.restore(name, PASS, destination="nas")
    assert OldWayNodes.names() == [old["name"]]
    now = {node: (nodes[node].folder / "node.pem").read_bytes() for node in (NODE, OTHER)}
    assert now[NODE] != held[NODE], "a node of the cluster has a certificate of this primary"
    assert now[OTHER] == held[OTHER], "one that works the old way is left as it is"


def test_a_node_that_is_paired_while_a_backup_runs_is_no_old_node_there(
    first,
    second,
    nodes,  # noqa: F811
    monkeypatch,
):
    record = {**nodes[OTHER].record}
    NodePairing.record_path(OTHER).unlink()
    mark = OldWayNodes.mark

    def then_paired():
        mark()
        NodePairing.publish(record)

    with monkeypatch.context() as patch:
        patch.setattr(OldWayNodes, "mark", then_paired)
        name, _ = back_up(first)
    lose(first)
    second.use()
    second.backups.restore(name, PASS, destination="nas")
    # The certificate's note and the door's list are not in a backup, so only the record can tell.
    (ClusterTls.directory() / "nodes" / f"{OTHER}.json").unlink(missing_ok=True)
    OldWayNodes.mark()
    assert {node["node"] for node in NodePairing.paired()} == {NODE, OTHER}
    assert OldWayNodes.names() == []


def test_a_node_that_is_paired_again_while_it_is_marked_is_no_old_node(
    first,
    nodes,  # noqa: F811
    monkeypatch,
):
    new = {**nodes[OTHER].record}
    old = {key: value for key, value in new.items() if key != "old_way"}
    NodePairing.record_path(OTHER).write_text(json.dumps(old))
    (ClusterTls.directory() / "nodes" / f"{OTHER}.json").unlink(missing_ok=True)
    note = OldWayNodes._note

    def paired_first(node_id, *, waits):
        if node_id == OTHER:
            assert waits, "the record of 0.9.11 was read before the new pairing"
            NodePairing.publish(new)
        note(node_id, waits=waits)

    monkeypatch.setattr(OldWayNodes, "_note", paired_first)
    OldWayNodes.mark()
    assert OldWayNodes.names() == []


def test_a_restore_that_is_stopped_again_and_again_loses_nothing(first, second, monkeypatch):
    first.backups.accounts_path.with_name("signing-key.pem").write_text("the signing key")
    name, _ = back_up(first)
    sections = first.backups.open((first.share / "nas" / name).read_bytes(), PASS)
    wanted = BackupIdentity.read(sections["identity"])
    lose(first)
    second.use()
    own_id = NodeIdentity.read()
    write = AdminBackups._write_private

    def attempt(allowed):
        """One restore that is stopped at the write after `allowed` ones."""
        left = iter(range(allowed))

        def limited(*arguments):
            if next(left, None) is None:
                raise KeyboardInterrupt
            return write(*arguments)

        with monkeypatch.context() as patch:
            patch.setattr(AdminBackups, "_write_private", limited)
            try:
                return second.backups.restore(name, PASS, destination="nas")
            except KeyboardInterrupt:
                return None

    stops = 0
    while (done := attempt(stops)) is None:
        stops += 1
    assert stops > len(wanted), "each file of the identity was once the one that was not written"
    for path, data in wanted.items():
        assert (second.home / path).read_bytes() == data, path
    assert {record["node"] for record in NodePairing.paired()} == {NODE, OTHER}
    replaced = second.home / ".local/share/dreamference/replaced"
    kept = [path.read_text().strip() for path in replaced.glob("*/.config/dreamference/node-id")]
    assert kept == [own_id] and "were moved to" in done["summary"]
    assert "Not in this backup" not in second.backups.run()["summary"]


def test_the_documented_steps_on_a_fresh_machine(first, second):
    """Both files copied into the new machine's own backup folder, then Admin's own actions."""
    name, _ = back_up(first)
    second.use()
    act = second.backups.handlers()
    assert act["backup.status"]({})["fields"]["backups"] == []
    folder = second.backups.own_folder
    shutil.copytree(first.share / "nas", folder)
    set_to = {"destination": "this-node", "passphrase": PASS}
    assert "Not in this backup" not in act["backup.destination"](set_to)["summary"]
    (offered,) = act["backup.status"]({})["fields"]["backups"]
    assert offered["file"] == name and offered["needsPassphrase"]
    done = act["backup.restore"]({"backup": name, "passphrase": PASS})
    assert done["fields"]["restored"][-1] == "authority", done
    done = second.backups.run()
    assert done["ok"] and "Not in this backup" not in done["summary"], done


def test_a_session_that_starts_during_the_restore_is_kept(tmp_path, monkeypatch):
    source, target, place = (
        BackupFolders(tmp_path / "a"),
        tmp_path / "b/.ragon/ask/x",
        tmp_path / "p",
    )
    place.mkdir()
    (tmp_path / "a/.ragon/ask").mkdir(parents=True)
    (tmp_path / "a/.ragon/ask/x").write_text("from the backup")
    key = os.urandom(32)
    source.write(place, "one.folders", key)
    copy = shutil.copyfileobj

    def slow(*arguments):
        copy(*arguments)
        target.write_text("made meanwhile")

    monkeypatch.setattr(shutil, "copyfileobj", slow)
    assert BackupFolders(tmp_path / "b").restore(place, "one.folders", key) == 1
    assert target.read_text() == "made meanwhile"
    assert [path.name for path in target.parent.iterdir()] == ["x"]


def test_older_folder_restore_respects_archived_rollouts_and_merges_missing_titles(tmp_path):
    folders = BackupFolders(tmp_path)
    root = folders.root
    thread = "11111111-1111-4111-8111-111111111111"
    other = "22222222-2222-4222-8222-222222222222"
    rollout = f"rollout-2026-12-01T10-00-00-{thread}.jsonl"
    original = root / "sessions/2026/12/01" / rollout
    archived = root / "archived_sessions" / rollout
    original.parent.mkdir(parents=True)
    original.write_bytes(b'{"type":"session_meta"}\n')
    index = root / "session_index.jsonl"
    time = "2026-12-01T10:00:00Z"
    old_name = f'{{"id":"{thread}","thread_name":"Backed up","updated_at":"{time}"}}\n'
    old_other = f'{{"id":"{other}","thread_name":"Old name","updated_at":"{time}"}}\n'
    new_other = old_other.replace("Old name", "New name")
    index.write_text(old_name + old_other, encoding="utf-8")
    key = os.urandom(32)
    assert folders.write(tmp_path, "one.folders", key) == ""

    archived.parent.mkdir()
    original.rename(archived)
    newer = archived.read_bytes() + b'{"type":"response_item"}\n'
    archived.write_bytes(newer)
    index.write_text(new_other, encoding="utf-8")

    folders.restore(tmp_path, "one.folders", key)
    assert list(root.rglob(rollout)) == [archived]
    assert archived.read_bytes() == newer
    assert index.read_text(encoding="utf-8") == new_other + old_name
    folders.restore(tmp_path, "one.folders", key)
    assert index.read_text(encoding="utf-8") == new_other + old_name


@pytest.fixture
def standalone_backups(primary, tmp_path, monkeypatch):  # noqa: F811
    """A primary with local backups and no paired nodes."""
    monkeypatch.setattr(backup_folders, "OTHER_HOMES", str(tmp_path / "no-other-homes"))
    backups = AdminBackups()
    backups.set_destination("this-node", PASS)
    return backups


def test_linked_session_destination_is_reported_before_any_section_is_written(
    standalone_backups, tmp_path
):
    backups = standalone_backups
    sessions = backups.home / ".ragon" / "sessions"
    sessions.mkdir(parents=True)
    (sessions / "rollout.jsonl").write_text("backed-up session", encoding="utf-8")
    backups.settings_path.parent.mkdir(parents=True, exist_ok=True)
    backups.settings_path.write_text('setting = "backed up"\n', encoding="utf-8")
    backup = backups.run()
    assert backup["ok"], backup
    name = backup["fields"]["file"]
    sections = backups.open((backups.own_folder / name).read_bytes(), None)
    archive, key = backups._folders_entry(sections["folders"])
    BackupFolders(backups.home).check(backups.own_folder, archive, key)

    (sessions / "rollout.jsonl").unlink()
    sessions.rmdir()
    linked = tmp_path / "linked-sessions"
    linked.mkdir()
    sessions.symlink_to(linked, target_is_directory=True)
    current_settings = 'setting = "current"\n'
    backups.settings_path.write_text(current_settings, encoding="utf-8")

    try:
        result = backups.restore(name, None, only=("settings", "folders"))
    except BackupError as error:
        actual_settings = backups.settings_path.read_text(encoding="utf-8")
        assert "damaged" not in str(error).lower() and actual_settings == current_settings, (
            f"Valid archive refused with {error!s}; settings after refusal: {actual_settings!r}"
        )
        assert any(word in str(error).lower() for word in ("link", "destination")), str(error)
        assert not list(linked.iterdir())
    else:
        assert "folders" in result["fields"]["restored"], result
        assert (linked / "rollout.jsonl").read_text(encoding="utf-8") == "backed-up session"


def test_backup_includes_or_reports_custom_codex_home_history(
    standalone_backups, tmp_path, monkeypatch
):
    backups = standalone_backups
    custom_home = tmp_path / "custom-history"
    monkeypatch.setenv("CODEX_HOME", str(custom_home))
    session = custom_home / SESSION
    session.parent.mkdir(parents=True)
    session.write_text("custom session", encoding="utf-8")

    result = backups.run()
    assert result["ok"], result
    name = result["fields"]["file"]
    sections = backups.open((backups.own_folder / name).read_bytes(), None)
    assert "identity" in sections, "fixture did not take a primary backup"
    restored = BackupFolders(tmp_path / "restored")
    if "folders" in sections:
        archive, key = backups._folders_entry(sections["folders"])
        restored.restore(backups.own_folder, archive, key)
    recovered = restored.root / SESSION
    if recovered.is_file():
        assert recovered.read_text(encoding="utf-8") == "custom session"
    else:
        summary = result["summary"].lower()
        assert ("codex_home" in summary or custom_home.name in summary) and any(
            phrase in summary for phrase in ("left out", "not in", "omitted", "skipped")
        ), f"Custom session missing from the archive and omission report: {result['summary']}"


def test_a_scheduled_backup_without_codex_home_still_reports_the_custom_history(
    standalone_backups, tmp_path, monkeypatch
):
    backups = standalone_backups
    custom_home = tmp_path / "custom-history"
    (custom_home / SESSION).parent.mkdir(parents=True)
    (custom_home / SESSION).write_text("custom session", encoding="utf-8")
    monkeypatch.setenv("CODEX_HOME", str(custom_home))
    assert str(custom_home) in backups.run()["summary"]

    monkeypatch.delenv("CODEX_HOME")
    summary = backups.run(scheduled=True)["summary"]
    assert str(custom_home) in summary and "last seen" in summary

    monkeypatch.setenv("CODEX_HOME", str(backups.home / ".ragon"))
    assert "CODEX_HOME" not in backups.run()["summary"]


def test_an_upgraded_backup_timer_reports_unknown_custom_history(standalone_backups, monkeypatch):
    backups = standalone_backups
    monkeypatch.delenv("CODEX_HOME", raising=False)
    state = backups._state()
    state.update(schedule={"every": "day", "at": "12:00"}, since="2026-12-01T11:00:00+00:00")
    backups._save_state(state)
    backups.clock = lambda: datetime(2026, 12, 1, 12, tzinfo=UTC)

    result = backups.tick()

    assert result is not None and result["ok"], result
    assert "could not confirm the active CODEX_HOME" in result["summary"]


def test_a_known_custom_history_is_reported_without_reading_it(
    standalone_backups, tmp_path, monkeypatch
):
    custom_home = tmp_path / "custom-history"
    custom_home.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(custom_home))

    result = standalone_backups.run()

    assert result["ok"] and str(custom_home) in result["summary"], result


def test_an_invalid_codex_home_does_not_break_backup_or_schedule(
    standalone_backups, tmp_path, monkeypatch
):
    backups = standalone_backups
    custom_home = tmp_path / "custom-history"
    custom_home.symlink_to(custom_home, target_is_directory=True)
    monkeypatch.setenv("CODEX_HOME", str(custom_home))
    monkeypatch.setattr(backups, "systemctl", lambda args: 0)

    backups.set_schedule("day", "12:00")
    result = backups.run()

    assert result["ok"], result
    summary = result["summary"]
    assert "could not confirm the active CODEX_HOME" in summary or str(custom_home) in summary


@pytest.mark.skipif(
    sys.platform == "win32" or os.geteuid() == 0, reason="needs a folder this user cannot enter"
)
def test_an_unreadable_custom_history_is_reported_and_does_not_fail_the_backup(
    standalone_backups, tmp_path, monkeypatch
):
    custom_home = tmp_path / "custom-history"
    custom_home.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(custom_home))
    custom_home.chmod(0)
    try:
        result = standalone_backups.run()
    finally:
        custom_home.chmod(0o700)
    assert result["ok"] and str(custom_home) in result["summary"], result


def test_users_with_a_home_of_their_own_are_named_as_left_out(first, tmp_path, monkeypatch):
    for name in ("u1", "u2"):
        (tmp_path / "homes" / name).mkdir(parents=True)
    monkeypatch.setattr(backup_folders, "OTHER_HOMES", str(tmp_path / "homes"))
    assert (
        "the folders of 2 users with a Linux account of their own, their sessions and"
        in back_up(first)[1]
    )


def test_what_a_killed_helper_left_is_gone_after_the_next_call(first):
    back_up(first)
    text = first.root.script.read_text()
    stop = "ca_openssl cms -encrypt"
    assert text.count(stop) == 1
    first.root.script.write_text(text.replace(stop, "kill -9 $$\n    " + stop))
    assert first.root.run("export").returncode == -9
    (left,) = first.root.ca.glob("work.*")
    assert (left / "authority.tar").is_file()
    first.root.script.write_text(text)
    assert first.root.run("trust").returncode == 0
    assert not list(first.root.ca.glob("work.*"))


def test_promote_takes_the_accounts_and_not_the_identity(first, second):
    back_up(first)
    second.use()
    own = NodeIdentity.read()
    assert emergency._restore_newest(PASS, second.backups)
    assert second.backups.accounts_path.is_file()
    assert NodeIdentity.read() == own and not (second.home / ".ssh/ragon-node_ed25519").exists()


def test_a_backup_from_before_restores_and_the_next_one_says_what_it_lacks(first, monkeypatch):
    monkeypatch.setattr(AdminBackups, "_is_primary", lambda _self: False)
    name, _ = back_up(first)
    done = first.backups.restore(name, PASS)
    assert done["fields"]["restored"] == ["accounts", "settings"]
    monkeypatch.undo()
    first.use()
    first.monkeypatch.setattr(ClusterAuthority, "_ask", _asks())
    done = first.backups.run()
    assert done["ok"] and NOT_SET in done["summary"]


def _asks():
    from tests.test_cluster_certificates import REAL_ASK

    return REAL_ASK


@pytest.mark.parametrize("step", ["import.due", "cut"])
def test_an_import_that_was_cut_off_is_finished_by_the_next_call(first, second, step):
    name, _ = back_up(first)
    sections = first.backups.open((first.share / "nas" / name).read_bytes(), PASS)
    trust = (first.root.ca / "ca.pem").read_bytes()
    second.use()
    opener = BackupAuthority.check(sections["authority"], PASS)
    stop = "    ca_import_finish\n}" if step == "import.due" else "    rmdir import.due\n"
    text = second.root.script.read_text()
    assert text.count(stop) == 1
    second.root.script.write_text(text.replace(stop, "    exit 9\n" + stop))
    cut = second.root.run("import", request=opener + sections["authority"].decode())
    assert cut.returncode == 9
    second.root.script.write_text(text)
    assert second.root.run("trust").stdout.encode().startswith(trust)
    assert not (second.root.ca / "import.due").exists()
    # The authority this machine had is set aside, not deleted.
    (aside,) = second.root.ca.glob("replaced.*")
    assert (aside / "ca.key").is_file()


def test_folders_backup_round_trips_with_python_311_tar_stream_options(tmp_path, monkeypatch):
    open_tar = tarfile.open

    def open_as_on_python_311(*, mode, **kwargs):
        if mode.startswith("w|") and "compresslevel" in kwargs:
            raise TypeError("tarfile stream writes cannot take compresslevel on Python 3.11")
        return open_tar(mode=mode, **kwargs)

    monkeypatch.setattr(tarfile, "open", open_as_on_python_311)
    source = tmp_path / "source"
    target = tmp_path / "target"
    backup = tmp_path / "backup"
    backup.mkdir()
    relative = Path(".ragon") / SESSION
    session = source / relative
    session.parent.mkdir(parents=True)
    data = b'{"type":"session_meta"}\n'
    session.write_bytes(data)
    key = os.urandom(32)
    assert BackupFolders(source).write(backup, "one.folders", key) == ""
    BackupFolders(target).restore(backup, "one.folders", key)
    assert (target / relative).read_bytes() == data


def test_the_folders_file_is_read_only_whole_and_under_its_own_name(tmp_path, monkeypatch):
    monkeypatch.setattr(sealed_file, "CHUNK", 1000)
    data = os.urandom(5000)
    source, target, place = tmp_path / "a", tmp_path / "b", tmp_path / "place"
    place.mkdir()
    (source / ".ragon/ask").mkdir(parents=True)
    (source / ".ragon/ask/big").write_bytes(data)
    (source / ".ragon/ask/link").symlink_to("/etc/hostname")
    (source / ".ragon/auth.json").write_text("not a folder of the users")
    key = os.urandom(32)
    assert BackupFolders(source).write(place, "one.folders", key) == ""
    sealed = (place / "one.folders").read_bytes()
    assert data[:64] not in sealed
    assert stat.S_IMODE((place / "one.folders").stat().st_mode) == 0o600
    assert BackupFolders(target).restore(place, "one.folders", key) == 0
    found = [p.relative_to(target) for p in target.rglob("*") if p.is_file()]
    assert found == [Path(".ragon/ask/big")]
    assert (target / ".ragon/ask/big").read_bytes() == data
    first_chunk = 5 + 1000 + 16
    changed = {
        "cut": sealed[:first_chunk],
        "moved": sealed[first_chunk : 2 * first_chunk]
        + sealed[:first_chunk]
        + sealed[2 * first_chunk :],
        "bit": sealed[:-1] + bytes([sealed[-1] ^ 1]),
        "renamed": sealed,
    }
    for name, content in changed.items():
        (place / name).write_bytes(content)
        with pytest.raises(BackupError):
            BackupFolders(target).check(place, name, key)


def test_folders_that_do_not_fit_are_left_out_and_said(first, monkeypatch):
    monkeypatch.setattr(backup_folders, "RESERVE_BYTES", 2**62)
    _, summary = back_up(first)
    assert "users' folders" in summary and "not enough free space" in summary
    assert not list((first.share / "nas").glob("*.folders"))


def test_a_path_the_backup_never_holds_is_refused():
    for name in (".ssh/authorized_keys", ".config/dreamference/nodes/../x.json", "/etc/passwd"):
        data = json.dumps({".config/dreamference/node-id": "eA==", name: "eA=="}).encode()
        with pytest.raises(BackupError):
            BackupIdentity.read(data)
