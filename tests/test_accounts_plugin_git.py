"""Read-only dumb-HTTP plugin Git repository (accounts_plugin_git): paths, bundle bounds, caching."""

import io
import shutil
import subprocess
import tarfile
from pathlib import Path

import pytest

from dreamference.accounts import accounts_plugin_git as module
from dreamference.accounts.accounts_plugin_git import AccountsPluginGit

SHA = "a" * 40


def bundle(members: dict[str, bytes | None]) -> bytes:
    """Build a tar.gz; a None value makes a directory."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            if data is None:
                info.type = tarfile.DIRTYPE
                tar.addfile(info)
            else:
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


@pytest.mark.parametrize(
    "subpath",
    ["HEAD", "info/refs", "packed-refs", "objects/info/packs", f"objects/{SHA[:2]}/{SHA[2:]}",
     f"objects/pack/pack-{SHA}.pack", f"objects/pack/pack-{SHA}.idx"],
)
def test_allowed_subpaths(subpath):
    assert AccountsPluginGit.allowed_subpath(subpath)


@pytest.mark.parametrize(
    "subpath",
    ["", "config", "../HEAD", "objects/../HEAD", "objects//x", "./HEAD", "objects\\aa\\" + "b" * 38,
     f"objects/{SHA[:2].upper()}/{SHA[2:]}", f"objects/{SHA[:3]}/{SHA[3:]}",
     "objects/aa/" + "g" * 38, f"objects/pack/pack-{SHA}.keep", "objects/pack/evil.pack",
     "refs/heads/main", "objects/info/alternates"],
)
def test_refused_subpaths(subpath):
    assert not AccountsPluginGit.allowed_subpath(subpath)


def test_content_types():
    assert AccountsPluginGit.content_type("HEAD").startswith("text/plain")
    assert AccountsPluginGit.content_type("info/refs").startswith("text/plain")
    assert AccountsPluginGit.content_type("objects/pack/p.pack") == "application/x-git-packed-objects"
    assert AccountsPluginGit.content_type("objects/pack/p.idx") == "application/x-git-packed-objects-toc"
    assert AccountsPluginGit.content_type("objects/aa/bb") == "application/x-git-loose-object"


def test_unpack_extracts_files_and_directories(tmp_path):
    data = bundle({"dir/": None, "dir/a.txt": b"A", "b.txt": b"B"})
    AccountsPluginGit._unpack_bundle_into(data, tmp_path / "out")
    assert (tmp_path / "out/dir/a.txt").read_bytes() == b"A"
    assert (tmp_path / "out/b.txt").read_bytes() == b"B"


@pytest.mark.parametrize("name", ["../escape", "a/../b", "a\\b", "a/./b"])
def test_unpack_refuses_unsafe_paths(tmp_path, name):
    with pytest.raises(ValueError, match="unsafe bundle path"):
        AccountsPluginGit._unpack_bundle_into(bundle({name: b"x"}), tmp_path / "out")
    assert not (tmp_path / "escape").exists()


def test_unpack_refuses_links(tmp_path):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        info = tarfile.TarInfo("link")
        info.type = tarfile.SYMTYPE
        info.linkname = "/etc/passwd"
        tar.addfile(info)
    with pytest.raises(ValueError, match="unsupported bundle member"):
        AccountsPluginGit._unpack_bundle_into(buffer.getvalue(), tmp_path / "out")


def test_unpack_member_and_byte_caps(tmp_path, monkeypatch):
    monkeypatch.setattr(module, "BUNDLE_MEMBER_CAP", 2)
    with pytest.raises(ValueError, match="member limit"):
        AccountsPluginGit._unpack_bundle_into(bundle({"a": b"1", "b": b"2", "c": b"3"}), tmp_path / "m")
    monkeypatch.setattr(module, "BUNDLE_MEMBER_CAP", 100)
    monkeypatch.setattr(module, "BUNDLE_BYTES_CAP", 5)
    with pytest.raises(ValueError, match="byte limit"):
        AccountsPluginGit._unpack_bundle_into(bundle({"a": b"123", "b": b"456"}), tmp_path / "b")


def test_empty_plugins_and_missing_git_give_none(tmp_path, monkeypatch):
    repo = AccountsPluginGit(tmp_path / "cache")
    assert repo.ensure_bare_repo("d1", {}) is None
    monkeypatch.setattr(module.shutil, "which", lambda _name: None)
    assert repo.ensure_bare_repo("d1", {"p": {"bundle": bundle({"a": b"1"})}}) is None
    assert repo.read_object("HEAD", "d1", {"p": {"bundle": bundle({"a": b"1"})}}) is None


@pytest.mark.skipif(shutil.which("git") is None, reason="git not installed")
def test_bare_repo_is_built_cached_pruned_and_served(tmp_path):
    repo = AccountsPluginGit(tmp_path / "cache")
    plugins = {"alpha": {"bundle": bundle({"x.txt": b"hi"}), "category": ""}}
    first = repo.ensure_bare_repo("d1", plugins)
    assert first is not None and first.name == "d1.git"
    assert repo.ensure_bare_repo("d1", plugins) == first  # cached
    shown = subprocess.run(
        ["git", "--git-dir", str(first), "show", "HEAD:.agents/plugins/marketplace.json"],
        check=True, capture_output=True, text=True,
    ).stdout
    assert '"category": "General"' in shown and "./plugins/alpha" in shown
    assert '"installation": "AVAILABLE"' in shown and '"authentication": "ON_INSTALL"' in shown
    second = repo.ensure_bare_repo("d2", plugins)
    assert second is not None and not first.exists()
    served = repo.read_object("HEAD", "d2", plugins)
    assert served is not None and served[0].startswith("text/plain") and served[1].startswith(b"ref:")
    assert repo.read_object("config", "d2", plugins) is None
    assert repo.read_object(f"objects/{SHA[:2]}/{SHA[2:]}", "d2", plugins) is None


@pytest.mark.skipif(shutil.which("git") is None, reason="git not installed")
def test_read_object_refuses_symlink_out_of_repository(tmp_path):
    repo = AccountsPluginGit(tmp_path / "cache")
    plugins = {"alpha": {"bundle": bundle({"x.txt": b"hi"})}}
    bare = repo.ensure_bare_repo("d1", plugins)
    secret = tmp_path / "secret"
    secret.write_text("s")
    (bare / "packed-refs").unlink()
    (bare / "packed-refs").symlink_to(secret)
    assert repo.read_object("packed-refs", "d1", plugins) is None
