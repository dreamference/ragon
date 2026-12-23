"""Unit tests for `dreamference.remote.cloud_task_isolation` (RS-1)."""

import stat
import sys
from pathlib import Path

import pytest

from dreamference.remote import cloud_task_isolation
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_rules import WINDOWS
from dreamference.remote.cloud_task_space import Space


def _make_iso(root: Path, *, ok: bool = True) -> tuple[Isolation, list[str], list[str]]:
    made, dropped = [], []
    iso = Isolation(str(root), lambda n: (made.append(n), ok)[1], dropped.append)
    return iso, made, dropped


@pytest.mark.skipif(
    sys.platform == "win32", reason="unsafe roots are told by POSIX modes and owners"
)
def test_prepare_root_creates_private_dir_and_rejects_unsafe_roots(tmp_path, monkeypatch):
    iso, _, _ = _make_iso(tmp_path / "node-a" / "jobs")
    assert iso.prepare_root() is True and iso.prepare_root() is True
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert stat.S_IMODE(iso.root.lstat().st_mode) == 0o700

    iso.root.chmod(0o750)
    assert iso.prepare_root() is False
    with monkeypatch.context() as mp:
        mp.setattr(cloud_task_isolation.sys, "platform", WINDOWS)
        assert iso.prepare_root() is True
    iso.root.chmod(0o700)

    with monkeypatch.context() as mp:
        mp.setattr(cloud_task_isolation.os, "getuid", lambda: iso.root.lstat().st_uid + 1)
        assert iso.prepare_root() is False

    link_root = tmp_path / "link-jobs"
    link_root.symlink_to(iso.root)
    link_iso, link_made, _ = _make_iso(link_root)
    assert link_iso.prepare_root() is False
    assert link_iso.create("node-a") is None and link_made == []

    file_root = tmp_path / "file-jobs"
    file_root.write_text("x")
    assert _make_iso(file_root)[0].prepare_root() is False
    with monkeypatch.context() as mp:
        mp.setattr(Path, "mkdir", lambda *_a, **_k: None)
        assert _make_iso(tmp_path / "unmade")[0].prepare_root() is False


def test_create_builds_isolated_space_and_release_tears_down(tmp_path):
    iso, made, dropped = _make_iso(tmp_path / "jobs")
    space = iso.create("node-a_01")
    assert isinstance(space, Space)
    base = iso.root / "node-a_01"
    assert (space.task_id, space.netns) == ("node-a_01", "ragon-task-node-a_01")
    assert (space.root, space.work, space.home) == (base, base / "work", base / "home")
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert all(stat.S_IMODE(p.lstat().st_mode) == 0o700 for p in (base, space.work, space.home))
    assert made == ["ragon-task-node-a_01"] and iso.create("node-a_01") is None

    iso.release(Space(space.task_id, space.root, space.work, space.home, space.netns))
    assert dropped == [] and space.root.is_dir()

    iso.release(space)
    assert dropped == ["ragon-task-node-a_01"] and not space.root.exists() and iso.live == {}
    iso.release(space)
    assert dropped == ["ragon-task-node-a_01"] and iso.create("node-a_01") is not None


@pytest.mark.parametrize(
    "bad_id", ["", "a" * 65, "../node-a", "node-a/1", "example.invalid", "bad id", None, 42]
)
def test_create_rejects_invalid_ids(tmp_path, bad_id):
    iso, made, _ = _make_iso(tmp_path / "jobs")
    assert iso.create(bad_id) is None and made == [] and not iso.root.exists()


def test_create_rolls_back_on_failures_and_preserves_existing_dir(tmp_path, monkeypatch):
    fail_iso, made, _ = _make_iso(tmp_path / "ns-fail", ok=False)
    assert fail_iso.create("node-a") is None
    assert made == ["ragon-task-node-a"] and not (fail_iso.root / "node-a").exists()
    assert fail_iso.live == {}

    iso, made2, _ = _make_iso(tmp_path / "jobs")
    assert iso.prepare_root() is True
    stale = iso.root / "stale-1"
    stale.mkdir(mode=0o700)
    (stale / "keep.txt").write_text("keep")
    assert iso.create("stale-1") is None and (stale / "keep.txt").is_file()

    real_mkdir = Path.mkdir

    def fail_home(self: Path, *args: object, **kwargs: object) -> None:
        if self.name == "home":
            raise OSError("full")
        real_mkdir(self, *args, **kwargs)

    with monkeypatch.context() as mp:
        mp.setattr(Path, "mkdir", fail_home)
        assert iso.create("node-b") is None
    assert not (iso.root / "node-b").exists() and made2 == []


@pytest.mark.skipif(
    sys.platform == "win32", reason="the read-only guard is told by POSIX modes and links"
)
def test_remove_owned_folder_and_clear_readonly_guards(tmp_path, monkeypatch):
    first, second = tmp_path / "first", tmp_path / "second"
    first.mkdir(mode=0o700)
    second.mkdir(mode=0o700)
    (second / "safe.txt").write_text("safe")
    orig_id = first.lstat()
    first.rmdir()
    Isolation.remove_owned_folder(first, orig_id)
    second.rename(first)
    Isolation.remove_owned_folder(first, orig_id)
    assert (first / "safe.txt").is_file()

    ro, link, retried = tmp_path / "ro.txt", tmp_path / "ro-link", []
    ro.write_text("x")
    ro.chmod(stat.S_IREAD)
    link.symlink_to(ro)
    with pytest.raises(PermissionError):
        Isolation._clear_readonly(retried.append, str(ro), PermissionError("denied"))
    monkeypatch.setattr(cloud_task_isolation.sys, "platform", WINDOWS)
    Isolation._clear_readonly(retried.append, str(ro), PermissionError("denied"))
    assert retried == [str(ro)]
    with pytest.raises(PermissionError):
        Isolation._clear_readonly(retried.append, str(link), PermissionError("denied"))
    with pytest.raises(OSError, match="busy"):
        Isolation._clear_readonly(retried.append, str(ro), OSError("busy"))
