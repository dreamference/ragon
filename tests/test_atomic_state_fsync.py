"""A state file is on disk before it takes its name: a power cut must not leave it empty."""

import errno
import os
from pathlib import Path

import pytest

from dreamference.accounts.accounts_enterprise_secret_box import EnterpriseSecretBox
from dreamference.accounts.accounts_remote_io import write_json
from dreamference.accounts.groups import AccountsGroups
from dreamference.admin.backups import AdminBackups
from dreamference.advisor import rename_new
from dreamference.chat.gmail_search_service import GmailSearchService
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.node.move_primary import MovePrimary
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
    "move_primary": lambda folder: MovePrimary.write(folder / "move.json", b"state", 0o644),
}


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
    [
        pytest.param(
            writer,
            marks=pytest.mark.xfail(
                strict=True, raises=AssertionError, reason="bug #6101: primary move publishes before sync"
            ),
        )
        if writer == "move_primary"
        else writer
        for writer in WRITERS
    ],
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


def _without_hard_links(monkeypatch, refusal=errno.EPERM):
    def no_links(*_args, **_kwargs):
        raise OSError(refusal, "no hard links here")

    monkeypatch.setattr(os, "link", no_links)


@pytest.mark.skipif(os.name == "nt", reason="Windows publishes by rename, without a link")
def test_a_backup_on_a_share_without_hard_links_has_its_name_only_after_the_sync(
    tmp_path, monkeypatch, synced
):
    target = tmp_path / "a"
    named_early = []
    sync = os.fsync

    def fsync(descriptor):
        named_early.append(target.exists())
        sync(descriptor)

    monkeypatch.setattr(os, "fsync", fsync)
    _without_hard_links(monkeypatch)
    AdminBackups(tmp_path)._publish_exclusive(target, b"data")
    assert target.read_bytes() == b"data"
    assert (target.stat().st_ino, target.stat().st_size) in synced
    assert named_early and not any(named_early), "the final name was there before the sync"
    assert list(tmp_path.iterdir()) == [target]


@pytest.mark.skipif(os.name == "nt", reason="Windows publishes by rename, without a link")
@pytest.mark.parametrize("refusal", [errno.EPERM, errno.ENOTSUP])
def test_a_share_that_cannot_publish_in_one_step_still_gets_a_whole_backup(
    refusal, tmp_path, monkeypatch, synced
):
    target = tmp_path / "a"
    _without_hard_links(monkeypatch, refusal)
    # Nor a rename that refuses an existing name.
    monkeypatch.setattr(rename_new, "_native", lambda: None)
    AdminBackups(tmp_path)._publish_exclusive(target, b"data")
    assert target.read_bytes() == b"data"
    assert (target.stat().st_ino, target.stat().st_size) in synced
    assert list(tmp_path.iterdir()) == [target]


@pytest.mark.skipif(os.name == "nt", reason="Windows publishes by rename, without a link")
@pytest.mark.parametrize("one_step", [True, False])
def test_a_backup_on_a_share_without_hard_links_keeps_an_earlier_one(
    one_step, tmp_path, monkeypatch
):
    target = tmp_path / "a"
    target.write_bytes(b"earlier")
    _without_hard_links(monkeypatch)
    if not one_step:
        monkeypatch.setattr(rename_new, "_native", lambda: None)
    with pytest.raises(FileExistsError):
        AdminBackups(tmp_path)._publish_exclusive(target, b"data")
    assert target.read_bytes() == b"earlier"
    assert list(tmp_path.iterdir()) == [target]
