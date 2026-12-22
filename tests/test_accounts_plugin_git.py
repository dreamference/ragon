"""AccountsPluginGit: path allow-list, bounded bundle unpacking and the local bare repository."""

import io
import json
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

from dreamference.accounts import accounts_plugin_git as mod
from dreamference.accounts.accounts_plugin_git import AccountsPluginGit

SHA = "a" * 40
LOOSE = f"objects/{SHA[:2]}/{SHA[2:]}"


def _tar(members) -> bytes:
    """members: (name, bytes | None for a directory | 'link')."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        for name, data in members:
            info = tarfile.TarInfo(name)
            if data is None:
                info.type = tarfile.DIRTYPE
                tar.addfile(info)
            elif data == "link":
                info.type = tarfile.SYMTYPE
                info.linkname = "/etc/passwd"
                tar.addfile(info)
            else:
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
    return buf.getvalue()


@pytest.mark.parametrize(
    "subpath",
    [
        "HEAD",
        "info/refs",
        "packed-refs",
        "objects/info/packs",
        LOOSE,
        f"objects/pack/pack-{SHA}.pack",
        f"objects/pack/pack-{SHA}.idx",
    ],
)
def test_allowed_subpaths(subpath):
    assert AccountsPluginGit.allowed_subpath(subpath)


@pytest.mark.parametrize(
    "subpath",
    [
        "",
        "config",
        "../HEAD",
        "objects/../HEAD",
        "./HEAD",
        "HEAD/",
        "info\\refs",
        "objects/aa/" + "b" * 37,
        "objects/AA/" + "B" * 38,
        f"objects/{SHA[:2]}/{SHA[2:]}/x",
        "objects/pack/pack-xyz.pack",
        f"objects/pack/pack-{SHA}.keep",
        "objects//" + "b" * 38,
        "refs/heads/main",
    ],
)
def test_refused_subpaths(subpath):
    assert not AccountsPluginGit.allowed_subpath(subpath)


def test_content_types():
    ct = AccountsPluginGit.content_type
    assert ct("HEAD").startswith("text/plain")
    assert ct(f"objects/pack/pack-{SHA}.pack") == "application/x-git-packed-objects"
    assert ct(f"objects/pack/pack-{SHA}.idx") == "application/x-git-packed-objects-toc"
    assert ct(LOOSE) == "application/x-git-loose-object"


def test_unpack_writes_files_and_directories(tmp_path):
    bundle = _tar([("p/", None), ("p/a.txt", b"A"), ("p/sub/b.txt", b"B")])
    AccountsPluginGit._unpack_bundle_into(bundle, tmp_path / "out")
    assert (tmp_path / "out/p/a.txt").read_bytes() == b"A"
    assert (tmp_path / "out/p/sub/b.txt").read_bytes() == b"B"


@pytest.mark.parametrize("name", ["../evil", "a/../../evil", "a\\b", "a//b", "./x"])
def test_unpack_refuses_unsafe_paths(tmp_path, name):
    with pytest.raises(ValueError, match="unsafe"):
        AccountsPluginGit._unpack_bundle_into(_tar([(name, b"x")]), tmp_path / "out")
    assert not (tmp_path / "evil").exists()


@pytest.mark.parametrize(
    ("name", "contents"),
    [("notes:draft", b"x"), ("folder./readme", b"x"), ("NUL.txt", b"x"), ("notes:draft", None)],
)
def test_unpack_refuses_nonportable_windows_members(tmp_path, monkeypatch, name, contents):
    dest = tmp_path / "out"
    monkeypatch.setattr(mod, "WINDOWS", True)
    with pytest.raises(ValueError, match="unsafe bundle path"):
        AccountsPluginGit._unpack_bundle_into(_tar([(name, contents)]), dest)
    assert list(dest.iterdir()) == []


@pytest.mark.parametrize("contents", [b"x", None])
def test_unpack_refuses_members_resolving_outside_stage(tmp_path, monkeypatch, contents):
    dest = tmp_path / "out"
    resolve = Path.resolve

    def resolve_member(path, *args, **kwargs):
        if path == dest / "member":
            return resolve(tmp_path / "sibling" / "member")
        return resolve(path, *args, **kwargs)

    monkeypatch.setattr(Path, "resolve", resolve_member)
    with pytest.raises(ValueError, match="unsafe bundle path"):
        AccountsPluginGit._unpack_bundle_into(_tar([("member", contents)]), dest)
    assert list(dest.iterdir()) == []


def test_unpack_refuses_links_and_enforces_caps(tmp_path, monkeypatch):
    with pytest.raises(ValueError, match="unsupported"):
        AccountsPluginGit._unpack_bundle_into(_tar([("l", "link")]), tmp_path / "o1")
    monkeypatch.setattr(mod, "BUNDLE_MEMBER_CAP", 2)
    with pytest.raises(ValueError, match="member limit"):
        AccountsPluginGit._unpack_bundle_into(
            _tar([("a", b"1"), ("b", b"1"), ("c", b"1")]), tmp_path / "o2"
        )
    monkeypatch.setattr(mod, "BUNDLE_MEMBER_CAP", 100)
    monkeypatch.setattr(mod, "BUNDLE_BYTES_CAP", 3)
    with pytest.raises(ValueError, match="byte limit"):
        AccountsPluginGit._unpack_bundle_into(_tar([("a", b"12"), ("b", b"34")]), tmp_path / "o3")


def test_no_plugins_or_no_git_gives_no_repository(tmp_path, monkeypatch):
    git = AccountsPluginGit(tmp_path / "cache")
    assert git.ensure_bare_repo("d", {}) is None
    monkeypatch.setattr(mod.shutil, "which", lambda _name: None)
    assert git.ensure_bare_repo("d", {"p": {"bundle": _tar([("f", b"1")])}}) is None
    assert git.read_object("HEAD", "d", {"p": {"bundle": b""}}) is None


needs_git = pytest.mark.skipif(shutil.which("git") is None, reason="git is not installed")


@needs_git
def test_bare_repository_is_built_cached_and_pruned(tmp_path):
    cache = tmp_path / "cache"
    git = AccountsPluginGit(cache)
    plugins = {"alpha": {"bundle": _tar([("plugin.json", b"{}")]), "category": None}}
    legacy = cache / "one.git"
    (legacy / "info").mkdir(parents=True)
    (legacy / "HEAD").touch()
    (legacy / "info" / "refs").touch()
    bare = git.ensure_bare_repo("one", plugins)
    assert bare == cache / "v2-one.git" and (bare / "info" / "refs").is_file()
    assert not legacy.exists()
    assert git.ensure_bare_repo("one", plugins) == bare
    stale = bare
    other = git.ensure_bare_repo("two", plugins)
    assert other.name == "v2-two.git" and not stale.exists()
    assert list((tmp_path / "cache").glob("tmp*")) == []


@needs_git
def test_read_object_serves_only_allowed_existing_files(tmp_path):
    git = AccountsPluginGit(tmp_path / "cache")
    plugins = {
        "alpha": {"bundle": _tar([("plugin.json", b"{}")]), "installation_policy": "REQUIRED"}
    }
    content_type, head = git.read_object("HEAD", "d", plugins)
    assert content_type.startswith("text/plain") and head.startswith(b"ref: refs/heads/main")
    assert git.read_object("config", "d", plugins) is None
    assert git.read_object(LOOSE, "d", plugins) is None  # allowed name, no such object
    bare = git.ensure_bare_repo("d", plugins)
    assert bare is not None
    (bare / "packed-refs").unlink(missing_ok=True)
    (bare / "packed-refs").symlink_to(tmp_path / "outside")
    (tmp_path / "outside").write_text("secret")
    assert git.read_object("packed-refs", "d", plugins) is None


@needs_git
def test_marketplace_file_lists_each_plugin_with_defaults(tmp_path):
    git = AccountsPluginGit(tmp_path / "cache")
    plugins = {
        "b": {"bundle": _tar([("x", b"1")])},
        "a": {"bundle": _tar([("x", b"1")]), "category": "Dev"},
    }
    bare = git.ensure_bare_repo("d", plugins)
    import subprocess

    out = subprocess.run(
        ["git", "--git-dir", str(bare), "show", "main:.agents/plugins/marketplace.json"],
        capture_output=True,
        check=True,
    ).stdout
    entries = json.loads(out)["plugins"]
    assert [e["name"] for e in entries] == ["a", "b"]
    assert entries[0]["category"] == "Dev" and entries[1]["category"] == "General"
    assert entries[1]["policy"] == {"installation": "AVAILABLE", "authentication": "ON_INSTALL"}


def _mode_bundle(members: dict) -> bytes:
    """A .tar.gz with `name -> (content, mode)`."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w:gz") as tar:
        for name, (data, mode) in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = mode
            tar.addfile(info, io.BytesIO(data))
    return raw.getvalue()


def _cloned(tmp_path, members):
    """Materializes one plugin and clones it the way a client would (from the bare repo)."""
    store = AccountsPluginGit(tmp_path / "cache")
    bare = store.ensure_bare_repo("a" * 64, {"demo": {"bundle": _mode_bundle(members)}})
    assert bare is not None
    out = tmp_path / "clone"
    subprocess.run(["git", "clone", "-q", str(bare), str(out)], check=True, capture_output=True)
    return out / "plugins" / "demo"


@pytest.mark.skipif(shutil.which("git") is None, reason="git is not installed")
@pytest.mark.parametrize(
    "extra_members",
    [
        pytest.param({}, id="staged-only"),
        pytest.param(
            {"fixture/.git/hooks/sample": (b"sample", 0o755)},
            id="unstaged-executable",
        ),
    ],
)
def test_an_executable_member_stays_executable(tmp_path, extra_members):
    plugin = _cloned(
        tmp_path, {"bin/run.sh": (b"#!/bin/sh\n", 0o755), "a.txt": (b"x", 0o644), **extra_members}
    )
    files = subprocess.run(
        ["git", "ls-files", "--stage"],
        cwd=plugin,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.splitlines()
    assert {name: mode for mode, _, _, name in map(str.split, files)} == {
        "a.txt": "100644",
        "bin/run.sh": "100755",
    }
    if sys.platform != "win32":
        assert (plugin / "bin" / "run.sh").stat().st_mode & 0o111


@pytest.mark.skipif(shutil.which("git") is None, reason="git is not installed")
def test_executable_mode_survives_case_insensitive_directory_alias(tmp_path, monkeypatch):
    run_git = AccountsPluginGit._run_git

    def run_git_with_case_insensitive_checkout(args, cwd, *, stdin=None):
        result = run_git(args, cwd, stdin=stdin)
        if args[0] == "init":
            run_git(["config", "core.filemode", "false"], cwd)
            run_git(["config", "core.ignorecase", "true"], cwd)
            # Model the directory spelling already used by the first member.
            tools = cwd / "plugins" / "demo" / "tools"
            if not (tools / "run.sh").exists():
                alias = tools.with_name("TOOLS")
                (alias / "run.sh").rename(tools / "run.sh")
                alias.rmdir()
        return result

    monkeypatch.setattr(
        AccountsPluginGit, "_run_git", staticmethod(run_git_with_case_insensitive_checkout)
    )
    plugin = _cloned(
        tmp_path, {"tools/readme.txt": (b"x", 0o644), "TOOLS/run.sh": (b"#!/bin/sh\n", 0o755)}
    )
    files = run_git(["ls-files", "--stage"], plugin).decode().splitlines()
    assert {name: mode for mode, _, _, name in map(str.split, files)} == {
        "tools/readme.txt": "100644",
        "tools/run.sh": "100755",
    }


@pytest.mark.skipif(shutil.which("git") is None, reason="git is not installed")
def test_a_gitignore_in_the_bundle_does_not_drop_its_files(tmp_path):
    plugin = _cloned(
        tmp_path,
        {
            ".gitignore": (b"dist/\n*.log\n", 0o644),
            "dist/main.js": (b"1", 0o644),
            "x.log": (b"2", 0o644),
        },
    )
    assert (plugin / "dist" / "main.js").read_bytes() == b"1"
    assert (plugin / "x.log").read_bytes() == b"2"
