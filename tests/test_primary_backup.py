"""The primary's backup restored on another machine (FRONTDOOR R37, R38; A47, A74, A75).

Each machine is a home folder and an authority folder of its own, with the real root helper's
script and the real `openssl`; the first machine is deleted before the second one calls a node.
The node is another process with its own home, and nothing in it changes between the two.
"""

import json
import os
import shutil
import sqlite3
import stat
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.admin import backup_folders, sealed_file
from dreamference.admin.backup_authority import NOT_SET, OTHER_PASSPHRASE, BackupAuthority
from dreamference.admin.backup_error import BackupError
from dreamference.admin.backup_folders import BackupFolders
from dreamference.admin.backup_identity import BackupIdentity
from dreamference.admin.backups import AdminBackups
from dreamference.node import emergency
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_settings import NodeSettings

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
    share = tmp_path / "share"
    (share / "nas").mkdir(parents=True)
    machine = Machine(Path.home(), authority, share, monkeypatch)
    machine.settings('kept = "a setting"\n')
    accounts = machine.backups.accounts_path
    accounts.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(accounts) as store:
        store.execute("create table people (name text)")
        store.execute("insert into people values ('alice')")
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


def lose(machine):
    """The machine is gone, its authority too."""
    shutil.rmtree(machine.home)
    shutil.rmtree(machine.root.state)


def test_a_paired_node_accepts_the_primary_restored_on_another_machine(first, second, nodes, port):  # noqa: F811
    identity = NodeIdentity.read()
    assert port.call(ClusterTls.primary_client_context()) == (b"served", "accepted")
    pinned = nodes[NODE].pin.read_bytes()
    name, summary = back_up(first)
    assert "Not in this backup" not in summary

    # After the backup: several revocations, so the nodes hold a much newer list than the backup.
    for _ in range(5):
        ClusterAuthority.revoke_node(OTHER)
    assert NodeCertificate.ensure(nodes[NODE].record) == ""
    held = NodeCertificate._list_number((nodes[NODE].folder / "trust.pem").read_text())
    shutil.copy(ClusterTls.directory() / "primary.pem", second.home / "old-primary.pem")
    lose(first)

    second.use()
    assert port.call(ClusterTls.primary_client_context())[0] is None, "a stranger to the node"
    done = second.backups.restore(name, PASS, destination="nas")
    assert done["fields"]["restored"] == [
        "accounts", "settings", "identity", "folders", "authority",
    ]  # fmt: skip
    assert "Not restored" not in done["summary"] and "have not got" not in done["summary"]

    with sqlite3.connect(second.backups.accounts_path) as store:
        assert store.execute("select name from people").fetchall() == [("alice",)]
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
    # And its own next backup needs no passphrase.
    assert "Not in this backup" not in second.backups.run()["summary"]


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
