"""The paired forge command accepts backup data and refuses legacy live operations."""

import io
from types import SimpleNamespace

import pytest

from dreamference.forge.forge_backup import ForgeBackup
from dreamference.forge.forge_serve import REFUSED, ForgeServe


def test_serve_receives_a_backup_set_from_the_raw_stdin(monkeypatch):
    seen = []
    stream = io.BytesIO(b"archive")
    monkeypatch.setattr("sys.stdin", SimpleNamespace(buffer=stream))
    monkeypatch.setattr(
        ForgeBackup, "receive", classmethod(lambda cls, name, data: seen.append((name, data)) or 0)
    )
    assert ForgeServe.serve("forge-backup-receive", ["forge-20151027-063000"]) == 0
    assert seen == [("forge-20151027-063000", stream)]


@pytest.mark.parametrize(
    ("operation", "arguments"),
    [
        ("forge-mirror-plan", []),
        ("forge-mirror-apply", []),
        ("forge-restore", ["forge-20151027-063000"]),
        ("forge-promote", []),
        ("forge-hand-over", []),
        ("forge-unfreeze", []),
        ("forge-become-mirror", ["n-2", "forge-b"]),
        ("forge-backup-receive", []),
        ("forge-shell", []),
    ],
)
def test_paired_forge_commands_cannot_change_the_running_forge(operation, arguments, capsys):
    assert ForgeServe.serve(operation, arguments) == REFUSED
    assert "only receives backups" in capsys.readouterr().err
