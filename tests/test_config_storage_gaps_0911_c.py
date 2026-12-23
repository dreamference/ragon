"""0.9.11 changes in config storage and the sync egress report that had no test.

The atomic save keeps the file's mode with and without `os.fchmod` (Windows has none),
leaves the old file on a failed write, and the sync audit builds its console lazily.
"""

from __future__ import annotations

import json
import os
import stat

import pytest

from dreamference.audit import sync_egress_audit
from dreamference.audit.sync_egress_audit import SyncEgressAudit
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager

posix_modes = pytest.mark.skipif(os.name == "nt", reason="POSIX permission bits")


def _mode(path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


@posix_modes
def test_save_keeps_the_files_mode(tmp_path):
    path = tmp_path / "config.json"
    path.write_text("{}")
    path.chmod(0o600)
    ConfigFileStorageManager.save_config_dict(path, {"a": 1})
    assert _mode(path) == 0o600
    assert json.loads(path.read_text()) == {"a": 1}


@posix_modes
def test_save_keeps_the_mode_where_fchmod_is_missing(tmp_path, monkeypatch):
    path = tmp_path / "config.json"
    path.write_text("{}")
    path.chmod(0o640)
    monkeypatch.delattr(os, "fchmod")
    ConfigFileStorageManager.save_config_dict(path, {"b": 2})
    assert _mode(path) == 0o640
    assert json.loads(path.read_text()) == {"b": 2}
    assert [p.name for p in tmp_path.iterdir()] == ["config.json"]


def test_save_of_a_new_file_never_chmods(tmp_path, monkeypatch):
    monkeypatch.setattr(
        os, "fchmod", lambda *a: pytest.fail("no chmod for a new file"), raising=False
    )
    path = tmp_path / "new.json"
    ConfigFileStorageManager.save_config_dict(path, {"c": 3})
    assert json.loads(path.read_text()) == {"c": 3}


def test_failed_write_leaves_the_old_file_and_no_staging(tmp_path, monkeypatch):
    path = tmp_path / "config.json"
    path.write_text('{"old": true}')

    def boom(*args, **kwargs):
        raise OSError("disk full")

    monkeypatch.setattr(json, "dump", boom)
    with pytest.raises(OSError, match="disk full"):
        ConfigFileStorageManager.save_config_dict(path, {"new": 1})
    assert json.loads(path.read_text()) == {"old": True}
    assert [p.name for p in tmp_path.iterdir()] == ["config.json"]


def test_unparseable_existing_file_is_not_overwritten(tmp_path):
    path = tmp_path / "config.json"
    path.write_text("{not json")
    with pytest.raises(ValueError, match="so it was not overwritten"):
        ConfigFileStorageManager.save_config_dict(path, {"x": 1})
    assert path.read_text() == "{not json"


def test_sync_console_is_built_once_and_without_markup():
    sync_egress_audit._console.cache_clear()
    first = sync_egress_audit._console()
    assert sync_egress_audit._console() is first
    assert first._markup is False


def test_sync_prompt_is_refused_with_exit_2(capsys):
    assert SyncEgressAudit.from_cli("hello", False) == 2
    assert "--prompt has no effect with --sync" in capsys.readouterr().out
