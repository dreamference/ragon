"""The office suite on macOS and Windows: locations, first-use install, fake layouts only."""

import hashlib
import io
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ragon-rs" / "desk-env" / "bin"))
import desk_office
from desk_office import candidates, install, target
from desk_office_pins import OFFICE_PINS


def _pins(kind: str, key: str, data: bytes, url="https://example.invalid/x"):
    return {
        "approx_size_mb": 300,
        "source": "the vendor",
        "targets": {key: {"kind": kind, "url": url, "sha256": hashlib.sha256(data).hexdigest()}},
    }


def test_targets_and_unsupported_platform():
    assert target("darwin", "arm64") == "aarch64-apple-darwin"
    assert target("darwin", "x86_64") == "x86_64-apple-darwin"
    assert target("win32", "AMD64") == "x86_64-pc-windows-msvc"
    assert target("win32", "ARM64") == "aarch64-pc-windows-msvc"
    assert target("linux", "x86_64") is None


def test_shipped_pins_fail_closed_until_hashes_are_pinned(tmp_path):
    out = io.StringIO()
    code = install(
        OFFICE_PINS,
        platform="darwin",
        machine="arm64",
        home=tmp_path,
        env={},
        consent=True,
        airgapped=False,
        fetch=lambda *_: pytest.fail("fetched"),
        out=out,
    )
    assert code == 1 and "no pinned" in out.getvalue()


def test_mac_candidates_packed_user_then_system(tmp_path):
    found = candidates(tmp_path / "desk", "darwin", {}, tmp_path / "user-home")
    app = "LibreOffice.app/Contents/MacOS/soffice"
    assert found[1] == tmp_path / "desk" / "office" / app
    assert found[2] == tmp_path / "user-home" / "Applications" / app
    assert found[3] == Path("/Applications") / app


def test_windows_candidates_cover_per_user_and_program_files(tmp_path):
    env = {"LOCALAPPDATA": str(tmp_path / "local"), "ProgramFiles": str(tmp_path / "pf")}
    found = [
        p.relative_to(tmp_path).as_posix()
        for p in candidates(tmp_path / "desk", "win32", env, None)
        if tmp_path in p.parents
    ]
    assert found[0] == "desk/office/soffice.exe"
    assert "desk/office/program/soffice.exe" in found
    assert "local/Programs/LibreOffice/program/soffice.exe" in found
    assert "pf/LibreOffice/program/soffice.exe" in found


def _dmg_runner(tmp_path, calls, app=True):
    def run(argv):
        calls.append(argv[:2])
        if argv[0] == "hdiutil" and argv[1] == "attach":
            mount = Path(argv[argv.index("-mountpoint") + 1])
            if app:
                exe = mount / "LibreOffice.app/Contents/MacOS/soffice"
                exe.parent.mkdir(parents=True)
                exe.write_text("#!/bin/sh\n")
                exe.chmod(0o755)
        return 0

    return run


def test_mac_install_needs_consent_and_checks_hash_before_opening(tmp_path):
    data = b"disk image"
    calls: list = []
    base = {
        "platform": "darwin",
        "machine": "arm64",
        "home": tmp_path / "h",
        "env": {},
        "airgapped": False,
        "run": _dmg_runner(tmp_path, calls),
        "fetch": lambda url, path: path.write_bytes(data),
    }
    pins = _pins("dmg", "aarch64-apple-darwin", data)
    out = io.StringIO()
    assert install(pins, consent=False, out=out, **base) == 2
    assert "Install it now?" in out.getvalue() and "the vendor" in out.getvalue()
    assert calls == [] and not (tmp_path / "h").exists()
    bad = dict(base, fetch=lambda url, path: path.write_bytes(b"tampered"))
    assert install(pins, consent=True, out=io.StringIO(), **bad) == 1
    assert calls == []


@pytest.fixture(params=["direct", "symlink"])
def scratch_parent(request, tmp_path, monkeypatch):
    parent = tmp_path / "scratch"
    parent.mkdir()
    if request.param == "symlink":
        alias = tmp_path / "alias"
        alias.symlink_to(parent, target_is_directory=True)
        parent = alias
    monkeypatch.setattr(desk_office.tempfile, "tempdir", str(parent))


@pytest.mark.usefixtures("scratch_parent")
def test_mac_install_copies_app_per_user_and_detaches(tmp_path):
    data = b"disk image"
    calls: list = []
    home = tmp_path / "h"
    code = install(
        _pins("dmg", "aarch64-apple-darwin", data),
        platform="darwin",
        machine="arm64",
        home=home,
        env={},
        consent=True,
        airgapped=False,
        run=_dmg_runner(tmp_path, calls),
        fetch=lambda url, path: path.write_bytes(data),
        out=io.StringIO(),
    )
    assert code == 0
    assert (home / "Applications/LibreOffice.app/Contents/MacOS/soffice").is_file()
    assert calls == [["hdiutil", "attach"], ["hdiutil", "detach"]]
    assert candidates(tmp_path / "desk", "darwin", {}, home)[2].is_file()


def test_mac_image_without_app_is_detached_and_fails(tmp_path):
    data = b"x"
    calls: list = []
    code = install(
        _pins("dmg", "aarch64-apple-darwin", data),
        platform="darwin",
        machine="arm64",
        home=tmp_path / "h",
        env={},
        consent=True,
        airgapped=False,
        run=_dmg_runner(tmp_path, calls, app=False),
        fetch=lambda url, path: path.write_bytes(data),
        out=io.StringIO(),
    )
    assert code == 1 and calls[-1] == ["hdiutil", "detach"]


def test_windows_install_runs_per_user_msi_into_found_location(tmp_path):
    data = b"msi"
    seen: list = []
    local = tmp_path / "local"
    code = install(
        _pins("msi", "x86_64-pc-windows-msvc", data),
        platform="win32",
        machine="AMD64",
        home=tmp_path,
        env={"LOCALAPPDATA": str(local)},
        consent=True,
        airgapped=False,
        run=lambda argv: seen.append(argv) or 0,
        fetch=lambda url, path: path.write_bytes(data),
        out=io.StringIO(),
    )
    assert code == 0
    argv = seen[0]
    assert argv[:2] == ["msiexec", "/i"] and "/qn" in argv and "MSIINSTALLPERUSER=1" in argv
    where = next(a for a in argv if a.startswith("INSTALLLOCATION=")).split("=", 1)[1]
    assert Path(where) == local / "Programs" / "LibreOffice"
    expected = Path(where) / "program/soffice.exe"
    env = {"LOCALAPPDATA": str(local)}
    assert expected in candidates(tmp_path / "desk", "win32", env, None)


def test_windows_failed_installer_reports_failure(tmp_path):
    data = b"msi"
    code = install(
        _pins("msi", "x86_64-pc-windows-msvc", data),
        platform="win32",
        machine="AMD64",
        home=tmp_path,
        env={"LOCALAPPDATA": str(tmp_path)},
        consent=True,
        airgapped=False,
        run=lambda argv: 1603,
        fetch=lambda url, path: path.write_bytes(data),
        out=io.StringIO(),
    )
    assert code == 1


def test_airgapped_refuses_download_but_takes_a_local_installer(tmp_path):
    data = b"msi"
    pins = _pins("msi", "x86_64-pc-windows-msvc", data)
    out = io.StringIO()
    common = {
        "platform": "win32",
        "machine": "AMD64",
        "home": tmp_path,
        "env": {"LOCALAPPDATA": str(tmp_path)},
        "consent": True,
        "airgapped": True,
        "run": lambda argv: 0,
        "fetch": lambda *_: pytest.fail("network used"),
    }
    assert install(pins, out=out, **common) == 2
    assert "installer file you already have" in out.getvalue()
    local = tmp_path / "LibreOffice.msi"
    local.write_bytes(data)
    assert install(pins, installer=local, out=io.StringIO(), **common) == 0
    local.write_bytes(b"other")
    assert install(pins, installer=local, out=io.StringIO(), **common) == 1


def test_linux_is_not_installed_by_this_path(tmp_path):
    assert (
        install(
            OFFICE_PINS,
            platform="linux",
            machine="x86_64",
            home=tmp_path,
            env={},
            consent=True,
            airgapped=False,
            out=io.StringIO(),
        )
        == 1
    )


def test_setup_command_refuses_without_a_pin_and_leaves_home_alone(tmp_path):
    """`_office_setup` on a fake home refuses and never touches the home."""
    import subprocess

    bin_dir = Path(desk_office.__file__).parent
    result = subprocess.run(
        [sys.executable, "-I", "-S", "-B", str(bin_dir / "desk_tool.py"), "_office_setup", "--yes"],
        capture_output=True,
        text=True,
        env={"HOME": str(tmp_path), "PATH": ""},
        timeout=20,
        check=False,
    )
    assert result.returncode == 1
    assert "Install LibreOffice yourself" in result.stderr or "only on macOS" in result.stderr
    assert not (tmp_path / "Applications").exists()


def test_office_consent_text_names_the_size_and_the_source(capsys, monkeypatch):
    import platform

    import desk_tool

    monkeypatch.setattr(desk_tool, "WINDOWS", True)
    monkeypatch.setattr(platform, "machine", lambda: "AMD64")
    assert desk_tool.main("_office_consent", []) == 1
    assert not capsys.readouterr().out
    key = "x86_64-pc-windows-msvc"
    monkeypatch.setitem(OFFICE_PINS["targets"], key, _pins("msi", key, b"demo")["targets"][key])
    assert desk_tool.main("_office_consent", []) == 0
    text = capsys.readouterr().out
    assert "Install it now?" in text and "LibreOffice" in text
    assert str(OFFICE_PINS.get("approx_size_mb", 300)) in text
    assert str(OFFICE_PINS.get("source")) in text


def test_failed_promotion_keeps_the_existing_application_and_other_staging(tmp_path, monkeypatch):
    import fcntl
    import os

    home = tmp_path / "home"
    apps = home / "Applications"
    old = apps / desk_office.MAC_SOFFICE
    old.parent.mkdir(parents=True)
    old.write_bytes(b"previous")
    unrelated = apps / ".LibreOffice.app.ragon-new"
    unrelated.mkdir()
    (unrelated / "keep").touch()
    checked = []

    def fail_swap(staging, applications):
        # A concurrent installer cannot acquire the promotion lock.
        lock = os.open(apps, os.O_RDONLY)
        try:
            with pytest.raises(BlockingIOError):
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        finally:
            os.close(lock)
        checked.append(os.stat("LibreOffice.app", dir_fd=staging).st_ino)
        raise OSError("promotion failed")

    monkeypatch.setattr(desk_office, "_swap_app", fail_swap)
    calls = []
    code = install(
        _pins("dmg", "aarch64-apple-darwin", b"x"),
        platform="darwin",
        machine="arm64",
        home=home,
        env={},
        consent=True,
        airgapped=False,
        run=_dmg_runner(tmp_path, calls),
        fetch=lambda url, path: path.write_bytes(b"x"),
        out=io.StringIO(),
    )
    assert code == 1 and len(checked) == 1
    assert old.read_bytes() == b"previous" and (unrelated / "keep").is_file()
    assert sorted(apps.iterdir()) == sorted([old.parents[2], unrelated])
    assert calls[-1] == ["hdiutil", "detach"]


def test_promotion_refuses_symlinked_application_paths(tmp_path):
    source = tmp_path / "source"
    source.mkdir()
    outside = tmp_path / "outside"
    outside.mkdir()
    apps = tmp_path / "Applications"
    apps.symlink_to(outside, target_is_directory=True)
    with pytest.raises(OSError):
        desk_office._promote_app(source, apps)
    apps.unlink()
    apps.mkdir()
    (apps / "LibreOffice.app").symlink_to(outside, target_is_directory=True)
    with pytest.raises(OSError):
        desk_office._promote_app(source, apps)
    assert (apps / "LibreOffice.app").is_symlink()
    assert not list(outside.iterdir())


def test_oversized_download_without_content_length_is_never_installed(tmp_path, monkeypatch):
    import urllib.request

    class Opener:
        def open(self, url, timeout):
            return io.BytesIO(b"12345")

    monkeypatch.setattr(urllib.request, "build_opener", lambda handler: Opener())
    monkeypatch.setattr(desk_office, "MAX_INSTALLER_BYTES", 4)
    code = install(
        _pins("msi", "x86_64-pc-windows-msvc", b"12345"),
        platform="win32",
        machine="AMD64",
        home=tmp_path,
        env={},
        consent=True,
        airgapped=False,
        fetch=desk_office.download,
        run=lambda args: pytest.fail("installer ran"),
        out=io.StringIO(),
    )
    assert code == 1 and not list(tmp_path.iterdir())
    path = tmp_path / "copy"
    with pytest.raises(ValueError, match="size limit"):
        desk_office.copy_installer(io.BytesIO(b"12345"), path)
    assert path.stat().st_size <= 4


def test_local_installer_is_a_private_verified_snapshot(tmp_path):
    local = tmp_path / "update.msi"
    local.write_bytes(b"pinned")
    common = {
        "platform": "win32",
        "machine": "AMD64",
        "home": tmp_path,
        "env": {"LOCALAPPDATA": str(tmp_path)},
        "consent": True,
        "airgapped": True,
        "out": io.StringIO(),
    }
    pins = _pins("msi", "x86_64-pc-windows-msvc", b"pinned")
    link = tmp_path / "link.msi"
    link.symlink_to(local)
    assert install(pins, installer=link, run=lambda _: pytest.fail("ran symlink"), **common) == 1

    def run(args):
        local.write_bytes(b"changed")
        assert Path(args[2]).read_bytes() == b"pinned"
        return 0

    assert install(pins, installer=local, run=run, **common) == 0


@pytest.mark.parametrize(
    "platform,relative",
    [
        ("darwin", "Applications/LibreOffice.app/Contents/MacOS/soffice"),
        ("win32", "Programs/LibreOffice/program/soffice.exe"),
    ],
)
def test_setup_discovery_and_renderer_find_same_per_user_executable(tmp_path, platform, relative):
    import json
    import subprocess

    path = tmp_path / relative
    path.parent.mkdir(parents=True)
    path.touch(mode=0o755)
    script = """
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import desk_tool
desk_tool.WINDOWS = sys.argv[2] == 'win32'
sys.platform = sys.argv[2]
assert desk_tool.office_command() == Path(sys.argv[3])
raise SystemExit(desk_tool.main('_office_find', []))
"""
    argv = [
        sys.executable,
        "-I",
        "-S",
        "-B",
        "-c",
        script,
        str(Path(desk_office.__file__).parent),
        platform,
        str(path),
    ]
    result = subprocess.run(
        argv,
        env={"HOME": str(tmp_path), "LOCALAPPDATA": str(tmp_path), "PATH": ""},
        capture_output=True,
        text=True,
        check=True,
        timeout=10,
    )
    assert json.loads(result.stdout) == str(path)


def test_unknown_architecture_never_uses_an_x86_pin(tmp_path):
    code = install(
        _pins("dmg", "x86_64-apple-darwin", b"x"),
        platform="darwin",
        machine="unknown",
        home=tmp_path,
        env={},
        consent=True,
        airgapped=False,
        fetch=lambda *_: pytest.fail("fetched"),
        out=io.StringIO(),
    )
    assert code == 1 and not list(tmp_path.iterdir())


def test_relative_windows_install_folder_is_never_used(tmp_path):
    env = {"LOCALAPPDATA": "relative"}
    paths = candidates(tmp_path, "win32", env, None)
    assert all(path.is_absolute() for path in paths)
    code = install(
        _pins("msi", "x86_64-pc-windows-msvc", b"x"),
        platform="win32",
        machine="AMD64",
        home=tmp_path,
        env=env,
        consent=True,
        airgapped=False,
        fetch=lambda url, destination: destination.write_bytes(b"x"),
        run=lambda args: pytest.fail("installer ran"),
        out=io.StringIO(),
    )
    assert code == 1 and not list(tmp_path.iterdir())


def test_downloader_refuses_insecure_initial_address_and_redirect(tmp_path, monkeypatch):
    import urllib.request

    class Opener:
        def __init__(self, handler):
            self.handler = handler

        def open(self, url, timeout):
            request = urllib.request.Request(url)
            self.handler.redirect_request(
                request, None, 302, "", {}, "http://example.invalid/update"
            )
            pytest.fail("followed insecure redirect")

    monkeypatch.setattr(urllib.request, "build_opener", Opener)
    path = tmp_path / "installer"
    for url in ["http://example.invalid/update", "https://example.invalid/update"]:
        with pytest.raises(ValueError, match="https"):
            desk_office.download(url, path)
        assert not path.exists()


@pytest.mark.usefixtures("scratch_parent")
def test_image_with_an_external_executable_leaves_existing_app_alone(tmp_path, monkeypatch):
    home = tmp_path / "home"
    old = home / "Applications" / desk_office.MAC_SOFFICE
    old.parent.mkdir(parents=True)
    old.write_bytes(b"old")
    old.chmod(0o755)
    calls = []

    def run(argv):
        calls.append(argv[1])
        if argv[1] == "attach":
            mount = Path(argv[argv.index("-mountpoint") + 1])
            binary = mount / desk_office.MAC_SOFFICE
            binary.parent.mkdir(parents=True)
            binary.symlink_to(old)
        return 0

    def unexpected_promotion(app, target):
        pytest.fail("The installer tried to promote an image with an external executable")

    monkeypatch.setattr(desk_office, "_promote_app", unexpected_promotion)
    out = io.StringIO()
    result = install(
        _pins("dmg", "aarch64-apple-darwin", b"x"),
        platform="darwin",
        machine="arm64",
        home=home,
        env={},
        consent=True,
        airgapped=False,
        run=run,
        fetch=lambda _, dest: dest.write_bytes(b"x"),
        out=out,
    )
    assert result == 1 and calls == ["attach", "detach"]
    assert "does not contain a usable LibreOffice.app" in out.getvalue()
    assert old.read_bytes() == b"old"


@pytest.mark.skipif(
    sys.platform != "darwin", reason="native application directory exchange on macOS"
)
def test_native_replacement_exchanges_two_application_directories(tmp_path):
    old = tmp_path / "Applications/LibreOffice.app"
    new = tmp_path / "source"
    old.mkdir(parents=True)
    new.mkdir()
    (old / "old").touch()
    (new / "new").touch()
    desk_office._promote_app(new, old.parent)
    assert list(old.iterdir()) == [old / "new"]
    assert list(old.parent.iterdir()) == [old]
