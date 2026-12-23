"""Unit tests for dreamference.accounts.accounts_remote_io."""

import os
import stat
from pathlib import Path

import pytest

from dreamference.accounts import accounts_remote_io as rio
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import ROLE_ADMIN
from dreamference.config.file_lock import FileLock


def test_constants_and_is_admin() -> None:
    """Verify module constants and human-only admin actor checks."""
    assert rio.STATE_LIMIT == 8 * 1024 * 1024
    assert rio.FILE_MODE == 0o600
    assert "admin" in rio.NOT_ADMIN.lower()
    assert not rio.is_admin(None)
    assert not rio.is_admin({})
    assert not rio.is_admin({"role": "member", "email": "member@example.invalid"})
    assert rio.is_admin({"role": ROLE_ADMIN, "email": "admin@example.invalid"})
    assert rio.is_admin({"role": ROLE_ADMIN, "service": False, "node": "node-a"})
    assert not rio.is_admin({"role": ROLE_ADMIN, "service": True, "node": "node-a"})


def test_write_and_read_json_round_trip(tmp_path: Path) -> None:
    """Verify atomic JSON writes preserve 0600 permissions and round-trip cleanly."""
    target = tmp_path / "nested" / "policy.json"
    assert rio.read_json(target) is None
    assert rio.read_json_strict(target) is None
    payload = {"node": "node-a", "origin": "https://example.invalid"}
    rio.write_json(target, payload)
    if os.name != "nt":  # POSIX mode bits only; Windows reports 0666 for every file
        assert stat.S_IMODE(target.stat().st_mode) == rio.FILE_MODE
    assert rio.read_json_strict(target) == payload
    assert rio.read_json(target) == payload
    updated = {"node": "node-a", "enabled": True}
    rio.write_json(target, updated)
    assert rio.read_json_strict(target) == updated


def test_write_json_limit_and_temp_cleanup(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify oversize rejection and temp-file cleanup when atomic replace fails."""
    target = tmp_path / "policy.json"
    with monkeypatch.context() as patch:
        patch.setattr(rio, "STATE_LIMIT", 24)
        with pytest.raises(AccountsError, match="policy store is full"):
            rio.write_json(target, {"origin": "https://example.invalid"})
    assert not target.exists()

    def fail_replace(self: Path, dest: Path) -> Path:
        raise OSError(f"blocked {self.name} -> {dest.name}")

    monkeypatch.setattr(Path, "replace", fail_replace)
    with pytest.raises(OSError, match="blocked"):
        rio.write_json(target, {"node": "node-a"})
    assert list(tmp_path.iterdir()) == []


def test_read_json_damage_cases(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify non-regular, corrupt, null, and oversize files fail strict reads and return None leniently."""
    directory = tmp_path / "dir.json"
    directory.mkdir()
    with pytest.raises(AccountsError, match="damaged"):
        rio.read_json_strict(directory)
    assert rio.read_json(directory) is None
    bad = tmp_path / "bad.json"
    for content in ("{corrupt", "null"):
        bad.write_text(content, encoding="utf-8")
        with pytest.raises(AccountsError, match="damaged"):
            rio.read_json_strict(bad)
        assert rio.read_json(bad) is None
    monkeypatch.setattr(rio, "STATE_LIMIT", 8)
    bad.write_text('{"node":"node-a"}', encoding="utf-8")
    with pytest.raises(AccountsError, match="damaged"):
        rio.read_json_strict(bad)
    assert rio.read_json(bad) is None


def test_read_json_strict_races(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify lstat errors, inode replacement races, and mid-read growth past STATE_LIMIT."""
    target = tmp_path / "state.json"
    rio.write_json(target, {"node": "node-a"})
    real = target.lstat()
    with monkeypatch.context() as patch:
        patch.setattr(Path, "lstat", lambda _self: (_ for _ in ()).throw(PermissionError("denied")))
        with pytest.raises(AccountsError, match="cannot be read"):
            rio.read_json_strict(target)
        assert rio.read_json(target) is None
    with monkeypatch.context() as patch:
        patch.setattr(os.path, "samestat", lambda _a, _b: False)
        with pytest.raises(AccountsError, match="damaged"):
            rio.read_json_strict(target)
    shrunk = os.stat_result((*real[:6], 2, *real[7:]))
    with monkeypatch.context() as patch:
        patch.setattr(rio, "STATE_LIMIT", 4)
        patch.setattr(Path, "lstat", lambda _self: shrunk)
        with pytest.raises(AccountsError, match="damaged"):
            rio.read_json_strict(target)


def test_exclusive_lock_lifecycle(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Verify exclusive lock acquisition, unlock on exception, and tampered-lock detection."""
    events: list[str] = []
    monkeypatch.setattr(FileLock, "lock", lambda _stream: events.append("lock"))
    monkeypatch.setattr(FileLock, "unlock", lambda _stream: events.append("unlock"))
    target = tmp_path / "locks" / "policy.json"
    with rio.exclusive(target):
        events.append("body")
    assert events == ["lock", "body", "unlock"]
    assert (tmp_path / "locks" / ".policy.json.lock").is_file()
    events.clear()
    with pytest.raises(RuntimeError, match="boom"), rio.exclusive(target):
        events.append("raise")
        raise RuntimeError("boom")
    assert events == ["lock", "raise", "unlock"]
    events.clear()
    monkeypatch.setattr(os.path, "samestat", lambda _a, _b: False)
    with pytest.raises(AccountsError, match="Invalid policy lock"), rio.exclusive(target):
        pass
    assert events == []
