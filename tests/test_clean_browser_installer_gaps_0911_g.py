"""Gap tests for CleanBrowserInstaller platform normalisation, bin-dir preparation, download and local install."""

import hashlib
import io
import os
from pathlib import Path

import pytest

from dreamference.runner import clean_browser_installer as mod
from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

PIN = {
    "top_dir": "top",
    "relative_executable": "top/chrome",
    "version": "1.2.3",
    "platform_key": "linux64",
    "sha256": "ab" * 32,
    "url": "https://example.invalid/top.zip",
    "archive_name": "top.zip",
}


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        ("Linux", "linux"),
        ("linux2", "linux"),
        ("Darwin", "darwin"),
        ("darwin23", "darwin"),
        ("win32", "win32"),
    ],
)
def test_normalize_system(raw, expected):
    assert CleanBrowserInstaller._normalize_system(raw) == expected


@pytest.mark.parametrize(
    ("system", "raw", "expected"),
    [
        ("darwin", "aarch64", "arm64"),
        ("darwin", "ARM64", "arm64"),
        ("linux", "arm64", "aarch64"),
        ("linux", "AArch64", "aarch64"),
        ("linux", "AMD64", "x86_64"),
        ("win32", "x86_64", "x86_64"),
        ("linux", "riscv64", "riscv64"),
    ],
)
def test_normalize_machine(system, raw, expected):
    assert CleanBrowserInstaller._normalize_machine(system, raw) == expected


def test_is_within_and_strip_verbatim():
    assert CleanBrowserInstaller._is_within(Path("/a/b/c"), Path("/a/b"))
    assert CleanBrowserInstaller._is_within(Path("/a/b"), Path("/a/b"))
    assert not CleanBrowserInstaller._is_within(Path("/a/bc"), Path("/a/b"))
    assert not CleanBrowserInstaller._is_within(Path("/x"), Path("/a/b"))
    assert CleanBrowserInstaller._strip_verbatim("\\\\?\\C:\\x") == "C:\\x"
    assert CleanBrowserInstaller._strip_verbatim("C:\\x") == "C:\\x"


def test_prepare_bin_dir_creates_private_dirs(tmp_path):
    home = tmp_path / "home"
    bin_root = CleanBrowserInstaller._prepare_bin_dir(home)
    assert bin_root is not None and bin_root.is_dir()
    assert bin_root.parent.parent == home
    if os.name != "nt":
        assert bin_root.stat().st_mode & 0o777 == 0o700
        assert bin_root.parent.stat().st_mode & 0o777 == 0o700


@pytest.mark.skipif(os.name == "nt", reason="symlinks")
def test_prepare_bin_dir_refuses_symlinks(tmp_path, capsys):
    real = tmp_path / "real"
    real.mkdir()
    link = tmp_path / "link"
    link.symlink_to(real)
    assert CleanBrowserInstaller._prepare_bin_dir(link) is None
    assert "symlinked CODEX_HOME" in capsys.readouterr().err
    home = tmp_path / "home"
    home.mkdir()
    (home / mod.BROWSER_SUBDIR).symlink_to(real)
    assert CleanBrowserInstaller._prepare_bin_dir(home) is None
    assert "symlinked browser directory" in capsys.readouterr().err
    assert list(real.iterdir()) == []


def test_download_refused_when_airgapped(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(mod.AirgappedResolver, "level", staticmethod(lambda: "on"))
    monkeypatch.setattr(
        CleanBrowserInstaller, "_download_to_file", lambda *a: pytest.fail("network used")
    )
    assert CleanBrowserInstaller._download_and_install(tmp_path, PIN) is False
    err = capsys.readouterr().err
    assert "airgapped" in err and PIN["url"] in err and "--from top.zip" in err
    assert list(tmp_path.iterdir()) == []


def test_download_failure_reports_and_removes_temp(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(mod.AirgappedResolver, "level", staticmethod(lambda: mod.AIRGAPPED_OFF))

    def boom(url, dest):
        dest.write_bytes(b"partial")
        raise OSError("connection reset")

    monkeypatch.setattr(CleanBrowserInstaller, "_download_to_file", boom)
    assert CleanBrowserInstaller._download_and_install(tmp_path, PIN) is False
    assert "Could not download top.zip: connection reset" in capsys.readouterr().err
    assert list(tmp_path.iterdir()) == []


def test_download_success_installs_then_removes_temp(tmp_path, monkeypatch):
    monkeypatch.setattr(mod.AirgappedResolver, "level", staticmethod(lambda: mod.AIRGAPPED_OFF))
    seen = []
    monkeypatch.setattr(
        CleanBrowserInstaller, "_download_to_file", lambda url, dest: dest.write_bytes(b"x")
    )

    def fake_install(archive, root, pin):
        seen.append(archive.read_bytes())
        return True

    monkeypatch.setattr(CleanBrowserInstaller, "_install_from_local_archive", fake_install)
    assert CleanBrowserInstaller._download_and_install(tmp_path, PIN) is True
    assert seen == [b"x"]
    assert list(tmp_path.iterdir()) == []


class _Response(io.BytesIO):
    def __init__(self, data, headers):
        super().__init__(data)
        self.headers = headers

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


def test_download_to_file_streams_and_enforces_limits(tmp_path, monkeypatch):
    monkeypatch.setattr(
        mod.urllib.request,
        "urlopen",
        lambda url, timeout: _Response(b"hello", {"Content-Length": "5"}),
    )
    dest = tmp_path / "a.zip"
    CleanBrowserInstaller._download_to_file("u", dest)
    assert dest.read_bytes() == b"hello"
    monkeypatch.setattr(mod, "MAX_ARCHIVE_BYTES", 4)
    with pytest.raises(OSError, match="exceeds"):
        CleanBrowserInstaller._download_to_file(
            "u", tmp_path / "b.zip"
        )  # declared size over the limit
    monkeypatch.setattr(mod.urllib.request, "urlopen", lambda url, timeout: _Response(b"hello", {}))
    with pytest.raises(OSError, match="download exceeds"):
        CleanBrowserInstaller._download_to_file(
            "u", tmp_path / "c.zip"
        )  # no header: caught while streaming


def test_install_from_local_archive_refusals(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(
        CleanBrowserInstaller, "_extract_and_activate", lambda *a: pytest.fail("extracted")
    )
    assert (
        CleanBrowserInstaller._install_from_local_archive(tmp_path / "missing.zip", tmp_path, PIN)
        is False
    )
    assert "Archive not found" in capsys.readouterr().err
    archive = tmp_path / "top.zip"
    archive.write_bytes(b"data")
    assert CleanBrowserInstaller._install_from_local_archive(archive, tmp_path, PIN) is False
    err = capsys.readouterr().err
    assert hashlib.sha256(b"data").hexdigest() in err and "does not match pinned" in err
    monkeypatch.setattr(mod, "MAX_ARCHIVE_BYTES", 2)
    assert CleanBrowserInstaller._install_from_local_archive(archive, tmp_path, PIN) is False
    assert "refusing to read" in capsys.readouterr().err


def test_install_from_local_archive_extracts_on_matching_digest(tmp_path, monkeypatch):
    archive = tmp_path / "top.zip"
    archive.write_bytes(b"data")
    pin = {**PIN, "sha256": hashlib.sha256(b"data").hexdigest()}
    calls = []
    monkeypatch.setattr(
        CleanBrowserInstaller,
        "_extract_and_activate",
        lambda a, r, p: calls.append((a, r, p)) or True,
    )
    assert CleanBrowserInstaller._install_from_local_archive(archive, tmp_path, pin) is True
    assert calls == [(archive, tmp_path, pin)]


@pytest.mark.skipif(os.name == "nt", reason="symlinks")
def test_is_confined_staged_entry(tmp_path):
    top = tmp_path / "top"
    top.mkdir()
    (top / "f").write_text("x")
    (top / "inner").symlink_to(top / "f")
    (top / "out").symlink_to(tmp_path)
    assert CleanBrowserInstaller._is_confined_staged_entry(top / "f", top)
    assert CleanBrowserInstaller._is_confined_staged_entry(top / "inner", top)
    assert not CleanBrowserInstaller._is_confined_staged_entry(top / "out", top)
    assert not CleanBrowserInstaller._is_confined_staged_entry(top / "missing", top)
    assert not CleanBrowserInstaller._is_confined_staged_entry(
        top, top
    )  # strict_child: the root itself
