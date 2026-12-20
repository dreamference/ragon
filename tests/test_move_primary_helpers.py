"""Gaps in the move-primary helpers and the LAN copy key's forced command (0.9.11).

The wizard tests drive whole node steps; these pin the small branching helpers on their own:
the large-request gate, the bridge-name input check, the SQLite copy that keeps its inode, the
restore that skips an unchanged file, the JWT public half and the forced command's path check.
"""

from __future__ import annotations

import sqlite3
import sys
from pathlib import Path

import pytest

from dreamference.node import move_primary as mp
from dreamference.node.fleet_hub_fetch import FleetHubFetch
from dreamference.node.move_primary import MovePrimary

# NTFS has no POSIX mode bits (chmod only toggles read-only), so mode asserts are POSIX-only.
POSIX = sys.platform != "win32"


def test_large_request_gate_checks_size_ascii_and_structure() -> None:
    ok = MovePrimary.large_request_ok
    assert ok("a" * 100, 100)
    assert not ok("a", mp.MAX_STEP_BYTES + 1)
    assert ok("a", mp.MAX_STEP_BYTES)
    assert not ok("caf\u00e9", 5)
    at_limit = "," * mp.STEP_STRUCTURE_MAX
    assert ok(at_limit, len(at_limit))
    assert not ok(at_limit + "[", len(at_limit) + 1)
    # every one of { [ , : counts
    assert not ok("{:" * (mp.STEP_STRUCTURE_MAX // 2 + 1), 10)


def test_bridge_names_accepts_known_names_once_and_refuses_the_rest() -> None:
    assert MovePrimary.bridge_names({"bridges": ["chat", "chat"]}) == ["chat"]
    assert MovePrimary.bridge_names({"bridges": []}) == []
    for bad in (
        {"bridges": ["unknown"]},
        {"bridges": "chat"},
        {"bridges": ["chat"], "extra": 1},
    ):
        with pytest.raises(ValueError, match="bridges"):
            MovePrimary.bridge_names(bad)


def test_sqlite_copy_keeps_the_targets_inode_and_sets_its_mode(tmp_path: Path) -> None:
    src = tmp_path / "src.db"
    with sqlite3.connect(src) as db:
        db.execute("create table t (v integer)")
        db.execute("insert into t values (7)")
    target = tmp_path / "deep" / "dst.db"
    target.parent.mkdir()
    target.write_bytes(b"")
    inode = target.stat().st_ino
    MovePrimary.sqlite_copy(src, target, 0o600)
    assert target.stat().st_ino == inode
    if POSIX:
        assert target.stat().st_mode & 0o777 == 0o600
    with sqlite3.connect(target) as db:
        assert db.execute("select v from t").fetchall() == [(7,)]


def test_sqlite_copy_creates_missing_parent_folders(tmp_path: Path) -> None:
    src = tmp_path / "src.db"
    sqlite3.connect(src).close()
    target = tmp_path / "a" / "b" / "dst.db"
    MovePrimary.sqlite_copy(src, target, 0o640)
    assert target.exists()
    if POSIX:
        assert target.stat().st_mode & 0o777 == 0o640


def test_restore_file_leaves_an_equal_file_alone_and_rewrites_a_changed_one(
    tmp_path: Path,
) -> None:
    folder = tmp_path / "copy"
    folder.mkdir()
    (folder / "note").write_bytes(b"new")
    (folder / "note.mode").write_text("600")
    path = tmp_path / "live" / "note"
    path.parent.mkdir()
    path.write_bytes(b"new")
    path.chmod(0o600)
    inode = path.stat().st_ino
    MovePrimary.restore_file("note", path, folder)
    assert path.stat().st_ino == inode  # equal bytes and mode: not rewritten
    path.write_bytes(b"old")
    MovePrimary.restore_file("note", path, folder)
    assert path.read_bytes() == b"new"
    path.chmod(0o644)
    MovePrimary.restore_file("note", path, folder)
    if POSIX:
        assert path.stat().st_mode & 0o777 == 0o600


def test_restore_file_defaults_an_empty_mode_file_to_600(tmp_path: Path) -> None:
    folder = tmp_path / "copy"
    folder.mkdir()
    (folder / "note").write_bytes(b"x")
    (folder / "note.mode").write_text("")
    path = tmp_path / "out" / "note"
    MovePrimary.restore_file("note", path, folder)
    assert path.read_bytes() == b"x"
    if POSIX:
        assert path.stat().st_mode & 0o777 == 0o600


def test_jwt_public_is_empty_without_a_key_and_pem_with_one(tmp_path: Path) -> None:
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric import rsa

    assert MovePrimary.jwt_public(tmp_path / "none.pem") == ""
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    pem = tmp_path / "k.pem"
    pem.write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    out = MovePrimary.jwt_public(pem)
    assert out.startswith("-----BEGIN PUBLIC KEY-----")
    assert "PRIVATE" not in out


def test_forced_command_names_a_read_only_rrsync_on_the_folder() -> None:
    cmd = FleetHubFetch.forced_command("/usr/bin/rrsync", "/srv/hub/", "models--a--b")
    assert cmd == "/usr/bin/rrsync -ro /srv/hub/models--a--b"


@pytest.mark.parametrize(
    ("rrsync", "hub", "folder"),
    [
        ("/usr/bin/rr sync", "/srv/hub", "f"),
        ("rrsync", "/srv/hub", "f"),
        ("/usr/bin/rrsync", "/srv/../hub", "f"),
        ("/usr/bin/rrsync", '/srv/"hub', "f"),
        ("/usr/bin/rrsync", "/srv/hub", ".."),
        ("/usr/bin/rrsync", "/srv/hub", "a/b"),
        ("/usr/bin/rrsync", "/srv/hub", ""),
    ],
)
def test_forced_command_refuses_a_path_that_is_not_plain(rrsync, hub, folder) -> None:
    assert FleetHubFetch.forced_command(rrsync, hub, folder) is None


def test_mode_holds_compares_the_mode_bits_on_posix(tmp_path: Path) -> None:
    path = tmp_path / "f"
    path.write_bytes(b"x")
    path.chmod(0o600)
    if POSIX:
        assert MovePrimary.mode_holds(path, 0o600, private=True)
        assert not MovePrimary.mode_holds(path, 0o640, private=True)


def _open_up(path: Path) -> None:
    """Makes `path` readable by others: a Users read ACL on Windows, 0644/0755 on POSIX."""
    from dreamference.node.service_key import set_windows_acl

    set_windows_acl(path, private=False)
    if POSIX:
        path.chmod(0o755 if path.is_dir() else 0o644)


def test_a_restored_secret_is_private_after_replacement_and_after_an_equal_rollback(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The real snapshot-to-restore flow into a readable parent folder (NTFS records 0666)."""
    from dreamference.node.service_key import is_private_path

    live = tmp_path / "live" / "signing-key"
    live.parent.mkdir()
    _open_up(live.parent)  # a staged replacement inherits this readable parent ACL
    live.write_bytes(b"sk-ragon-secret")
    _open_up(live)  # NTFS: readable ACL and a recorded 0666; POSIX records the real 0600 below
    if POSIX:
        live.chmod(0o600)
    monkeypatch.setattr(MovePrimary, "paths", classmethod(lambda cls: {"signingKey": live}))
    monkeypatch.setattr(MovePrimary, "copy_dir", classmethod(lambda cls, _i: tmp_path / "copy"))
    inputs = {"move": "m1", "files": ["signingKey"]}
    MovePrimary.node_snapshot(inputs)
    if not POSIX:
        assert (tmp_path / "copy" / "signingKey.mode").read_text() in {"666", "444"}
    live.write_bytes(b"changed")
    _open_up(live)
    MovePrimary.node_restore(inputs)  # different bytes: a replacement
    assert live.read_bytes() == b"sk-ragon-secret"
    assert is_private_path(live)
    _open_up(live)
    MovePrimary.node_restore(inputs)  # equal bytes, readable file: must be repaired
    assert is_private_path(live)
