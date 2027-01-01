"""A state file is on disk before it takes its name: a power cut must not leave it empty."""

import errno
import os
from pathlib import Path

import pytest

from dreamference.accounts.accounts_enterprise_secret_box import EnterpriseSecretBox
from dreamference.accounts.accounts_remote_io import write_json
from dreamference.accounts.groups import AccountsGroups
from dreamference.admin.backups import AdminBackups
from dreamference.chat.gmail_search_service import GmailSearchService
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.node.node_power_settings import NodePowerSettings
from dreamference.node.node_settings import NodeSettings

WRITERS = {
    "enterprise_key": lambda folder: EnterpriseSecretBox(folder / "enterprise-secret.key").key(),
    "node_settings": lambda folder: NodeSettings._replace({"advertise": True}),
    "policy_json": lambda folder: write_json(folder / "policy.json", {}),
    "groups": lambda folder: AccountsGroups(folder / "groups.json")._save({}),
    "gmail_accounts": lambda folder: GmailSearchService._write_accounts({}, str(folder)),
    "night_task": lambda folder: NightShiftQueue._write_atomically(folder / "task.json", {}),
    "power_settings": lambda folder: NodePowerSettings._save({"plugs": {}, "nodes": {}}),
    "backup_key": lambda folder: AdminBackups(folder)._save_key(b"k" * 32, b"s" * 16),
    "backup_state": lambda folder: AdminBackups(folder)._save_state({"every": "day"}),
    "backup_archive": lambda folder: AdminBackups(folder)._publish_exclusive(folder / "a", b"data"),
}
not_synced = pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6101: the backup files are not synced"
)


@pytest.fixture
def synced(monkeypatch):
    """The inode and size of each file at the moment it was synced."""
    seen = set()
    real_fsync = os.fsync

    def fsync(descriptor):
        real_fsync(descriptor)
        status = os.fstat(descriptor)
        seen.add((status.st_ino, status.st_size))

    monkeypatch.setattr(os, "fsync", fsync)
    return seen


@pytest.mark.parametrize(
    "writer",
    [pytest.param(name, marks=not_synced if "backup" in name else ()) for name in WRITERS],
)
def test_state_writers_fsync_before_replace_or_link(writer, tmp_path, monkeypatch, synced):
    published = []

    def watched(real):
        def publish(source, target, *args, **kwargs):
            status = Path(source).stat()
            # The size too: a sync before the text left Python's buffer would not keep it.
            published.append((str(target), (status.st_ino, status.st_size) in synced))
            return real(source, target, *args, **kwargs)

        return publish

    monkeypatch.setattr(os, "replace", watched(os.replace))
    monkeypatch.setattr(os, "link", watched(os.link))
    # Windows publishes a backup by rename: it refuses an existing name there.
    monkeypatch.setattr(os, "rename", watched(os.rename))
    WRITERS[writer](tmp_path)
    assert published, "the writer published nothing"
    assert all(on_disk for _target, on_disk in published), published


@pytest.mark.skipif(os.name == "nt", reason="Windows publishes by rename, without a link")
@not_synced
def test_a_backup_on_a_share_without_hard_links_is_synced(tmp_path, monkeypatch, synced):
    def no_links(*_args, **_kwargs):
        # The copy made next may get the inode of the staged file: only its own sync counts.
        synced.clear()
        raise OSError(errno.EPERM, "no hard links here")

    monkeypatch.setattr(os, "link", no_links)
    target = tmp_path / "a"
    AdminBackups(tmp_path)._publish_exclusive(target, b"data")
    assert target.read_bytes() == b"data"
    assert (target.stat().st_ino, target.stat().st_size) in synced
