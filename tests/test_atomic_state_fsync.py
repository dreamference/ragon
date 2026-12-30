"""A state file is on disk before it takes its name: a power cut must not leave it empty."""

import os

import pytest

from dreamference.accounts.accounts_enterprise_secret_box import EnterpriseSecretBox
from dreamference.accounts.accounts_remote_io import write_json
from dreamference.accounts.groups import AccountsGroups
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
}


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6101: no fsync before the name")
@pytest.mark.parametrize("writer", WRITERS)
def test_state_writers_fsync_before_replace_or_link(writer, tmp_path, monkeypatch):
    synced, published = set(), []
    real_fsync = os.fsync

    def fsync(descriptor):
        real_fsync(descriptor)
        synced.add((os.fstat(descriptor).st_ino, os.fstat(descriptor).st_size))

    def watched(real):
        def publish(source, target, *args, **kwargs):
            status = os.stat(source)
            # The size too: a sync before the text left Python's buffer would not keep it.
            published.append((str(target), (status.st_ino, status.st_size) in synced))
            return real(source, target, *args, **kwargs)

        return publish

    monkeypatch.setattr(os, "fsync", fsync)
    monkeypatch.setattr(os, "replace", watched(os.replace))
    monkeypatch.setattr(os, "link", watched(os.link))
    WRITERS[writer](tmp_path)
    assert published, "the writer published nothing"
    assert all(on_disk for _target, on_disk in published), published
