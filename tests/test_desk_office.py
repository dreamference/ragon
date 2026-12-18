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
        "max_bytes": 512 * 1024 * 1024,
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


def test_download_over_pin_is_refused_without_a_length_header(tmp_path, monkeypatch):
    import urllib.request

    class Stream(io.BytesIO):
        def geturl(self):
            return "https://example.invalid/x"

    data = b"installer"
    pins = _pins("msi", "x86_64-pc-windows-msvc", data)
    pins["max_bytes"] = 4
    reads = []

    class Response(Stream):
        def read(self, size):
            reads.append(size)
            return super().read(size)

    def open_url(url, *, timeout):
        assert 0 < timeout <= 30
        return Response(data)

    monkeypatch.setattr(urllib.request, "urlopen", open_url)
    calls = []
    code = install(
        pins,
        platform="win32",
        machine="AMD64",
        home=tmp_path,
        env={"LOCALAPPDATA": str(tmp_path)},
        consent=True,
        airgapped=False,
        run=calls.append,
        out=io.StringIO(),
    )
    assert code == 1 and not calls
    assert reads == [5]


def test_local_installer_replacement_after_verification_cannot_change_installed_bytes(
    tmp_path, monkeypatch
):
    import desk_office

    source = tmp_path / "source.msi"
    source.write_bytes(b"verified")
    pins = _pins("msi", "x86_64-pc-windows-msvc", b"verified")
    verify = desk_office.sha256_of
    installed = []

    def replace_after_hash(path):
        digest = verify(path)
        source.write_bytes(b"changed")
        return digest

    def run(argv):
        staged = Path(argv[2])
        assert staged != source
        installed.append(staged.read_bytes())
        return 0

    monkeypatch.setattr(desk_office, "sha256_of", replace_after_hash)
    common = {
        "platform": "win32",
        "machine": "AMD64",
        "home": tmp_path,
        "env": {"LOCALAPPDATA": str(tmp_path)},
        "consent": True,
        "airgapped": True,
        "run": run,
        "out": io.StringIO(),
    }
    assert install(pins, installer=source, **common) == 0
    assert installed == [b"verified"]
    link = tmp_path / "link.msi"
    link.symlink_to(source)
    source.write_bytes(b"verified")
    assert install(pins, installer=link, **common) == 1
    assert installed == [b"verified"]


def test_failed_mac_promotion_keeps_the_installed_app(tmp_path, monkeypatch):
    import desk_office

    home = tmp_path / "home"
    old = home / "Applications" / "LibreOffice.app" / "installed"
    old.parent.mkdir(parents=True)
    old.write_bytes(b"previous")
    calls = []
    attempts = []

    def fail(staged, final):
        assert staged.parent.parent == final.parent
        assert (staged / "Contents" / "MacOS" / "soffice").is_file()
        assert old.read_bytes() == b"previous"
        attempts.append(staged)
        raise OSError("promotion failed")

    monkeypatch.setattr(desk_office, "_swap_apps", fail)
    data = b"installer"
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
    assert code == 1
    assert old.read_bytes() == b"previous"
    assert len(attempts) == 1 and not attempts[0].parent.exists()
    assert calls[-1] == ["hdiutil", "detach"]
