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


class Terminal(io.StringIO):
    def isatty(self):
        return True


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
    out = Terminal()
    code = install(
        OFFICE_PINS,
        platform="darwin",
        machine="arm64",
        home=tmp_path,
        env={},
        input_stream=Terminal("yes\n"),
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
        "fetch": lambda url: io.BytesIO(data),
    }
    pins = _pins("dmg", "aarch64-apple-darwin", data)
    out = Terminal()
    assert install(pins, input_stream=Terminal("n\n"), out=out, **base) == 2
    assert (
        "Install it now?" in out.getvalue()
        and pins["targets"]["aarch64-apple-darwin"]["url"] in out.getvalue()
    )
    assert calls == [] and not (tmp_path / "h").exists()
    bad = dict(base, fetch=lambda url: io.BytesIO(b"tampered"))
    assert install(pins, input_stream=Terminal("yes\n"), out=Terminal(), **bad) == 1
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
        input_stream=Terminal("yes\n"),
        airgapped=False,
        run=_dmg_runner(tmp_path, calls),
        fetch=lambda url: io.BytesIO(data),
        out=Terminal(),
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
        input_stream=Terminal("yes\n"),
        airgapped=False,
        run=_dmg_runner(tmp_path, calls, app=False),
        fetch=lambda url: io.BytesIO(data),
        out=Terminal(),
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
        input_stream=Terminal("yes\n"),
        airgapped=False,
        run=lambda argv: seen.append(argv) or 0,
        fetch=lambda url: io.BytesIO(data),
        out=Terminal(),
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
        input_stream=Terminal("yes\n"),
        airgapped=False,
        run=lambda argv: 1603,
        fetch=lambda url: io.BytesIO(data),
        out=Terminal(),
    )
    assert code == 1


def test_airgapped_refuses_download_but_takes_a_local_installer(tmp_path):
    data = b"msi"
    pins = _pins("msi", "x86_64-pc-windows-msvc", data)
    out = Terminal()
    common = {
        "platform": "win32",
        "machine": "AMD64",
        "home": tmp_path,
        "env": {"LOCALAPPDATA": str(tmp_path)},
        "input_stream": Terminal("yes\n"),
        "airgapped": True,
        "run": lambda argv: 0,
        "fetch": lambda *_: pytest.fail("network used"),
    }
    assert install(pins, out=out, **common) == 2
    assert "installer file you already have" in out.getvalue()
    local = tmp_path / "LibreOffice.msi"
    local.write_bytes(data)
    assert install(pins, installer=local, out=Terminal(), **common) == 0
    local.write_bytes(b"other")
    assert install(pins, installer=local, out=Terminal(), **common) == 1


def test_linux_is_not_installed_by_this_path(tmp_path):
    assert (
        install(
            OFFICE_PINS,
            platform="linux",
            machine="x86_64",
            home=tmp_path,
            env={},
            input_stream=Terminal("yes\n"),
            airgapped=False,
            out=Terminal(),
        )
        == 1
    )


def test_private_command_refuses_caller_supplied_yes_and_leaves_home_alone(tmp_path):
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
    assert result.returncode == 2
    assert "Unknown office setup option" in result.stderr
    assert not (tmp_path / "Applications").exists()


def _windows_setup(tmp_path, data=b"suite"):
    return {
        "pins": _pins("msi", "x86_64-pc-windows-msvc", data),
        "platform": "win32",
        "machine": "AMD64",
        "home": tmp_path,
        "env": {"LOCALAPPDATA": str(tmp_path)},
        "airgapped": False,
        "fetch": lambda *_: pytest.fail("unexpected download"),
        "run": lambda *_: pytest.fail("unexpected install"),
    }


@pytest.mark.parametrize("airgapped", [True, False])
def test_local_consent_identifies_only_the_selected_source(tmp_path, airgapped):
    request = _windows_setup(tmp_path)
    request["airgapped"] = airgapped
    local = tmp_path / "chosen.msi"
    local.write_bytes(b"suite")
    out = Terminal()
    assert install(**request, installer=local, input_stream=Terminal("no\n"), out=out) == 2
    assert "local installer" in out.getvalue() and str(local) in out.getvalue()
    assert "300 MB" in out.getvalue() and "Install it now?" in out.getvalue()
    assert "the vendor" not in out.getvalue() and "https://" not in out.getvalue()


@pytest.mark.parametrize("source", ["missing", "directory", "wrong_hash", "symlink"])
def test_invalid_local_source_never_prompts(tmp_path, source):
    local = tmp_path / "chosen.msi"
    if source == "directory":
        local.mkdir()
    elif source == "wrong_hash":
        local.write_bytes(b"other")
    elif source == "symlink":
        real = tmp_path / "regular.msi"
        real.write_bytes(b"suite")
        local.symlink_to(real)
    answer, out = Terminal("yes\n"), Terminal()
    assert install(**_windows_setup(tmp_path), installer=local, input_stream=answer, out=out) == 1
    assert answer.tell() == 0 and "Install it now?" not in out.getvalue()


@pytest.mark.parametrize("redirect", ["input", "prompt"])
def test_unattended_installer_never_fetches_or_dispatches(tmp_path, redirect):
    answer = io.StringIO("y\n") if redirect == "input" else Terminal("y\n")
    out = io.StringIO() if redirect == "prompt" else Terminal()
    assert install(**_windows_setup(tmp_path), input_stream=answer, out=out) == 2
    assert answer.tell() == 0 and not list(tmp_path.iterdir())


@pytest.mark.parametrize("answer", ["", "\n", "yes", "yes please\n", "yy\n", "y" + " " * 32 + "\n"])
def test_incomplete_oversized_or_negative_answer_cannot_install(tmp_path, answer):
    reply = Terminal(answer)
    assert install(**_windows_setup(tmp_path), input_stream=reply, out=Terminal()) == 2
    assert reply.tell() <= 16 and not list(tmp_path.iterdir())


@pytest.mark.parametrize("local_source", [False, True])
def test_oversized_stream_never_installs_even_with_valid_hash(tmp_path, monkeypatch, local_source):
    monkeypatch.setattr(desk_office, "MAX_INSTALLER_BYTES", 4)
    request = _windows_setup(tmp_path)
    local = None
    if local_source:
        local = tmp_path / "chosen.msi"
        local.write_bytes(b"suite")
    else:
        request["fetch"] = lambda _: io.BytesIO(b"suite")
    out = Terminal()
    assert install(**request, installer=local, input_stream=Terminal("yes\n"), out=out) == 1
    assert "size limit" in out.getvalue()
    assert ("Install it now?" in out.getvalue()) == (not local_source)


def test_local_bytes_changed_during_prompt_are_refused(tmp_path):
    local = tmp_path / "chosen.msi"
    local.write_bytes(b"suite")

    class ChangeDuringConsent(Terminal):
        def readline(self, limit):
            local.write_bytes(b"other")
            return super().readline(limit)

    out = Terminal()
    assert (
        install(
            **_windows_setup(tmp_path),
            installer=local,
            input_stream=ChangeDuringConsent("yes\n"),
            out=out,
        )
        == 1
    )
    assert "checksum" in out.getvalue()


def test_platform_installer_receives_only_a_verified_private_copy(tmp_path):
    local = tmp_path / "chosen.msi"
    local.write_bytes(b"suite")
    received = []

    def open_installer(argv):
        staged = Path(argv[2])
        assert staged != local
        received.append(staged)
        local.write_bytes(b"other")
        assert staged.read_bytes() == b"suite"
        return 0

    request = _windows_setup(tmp_path)
    request["run"] = open_installer
    assert install(**request, installer=local, input_stream=Terminal("yes\n"), out=Terminal()) == 0
    assert len(received) == 1 and not received[0].exists()


def test_changed_local_identity_is_refused_before_consent(tmp_path, monkeypatch):
    local = tmp_path / "chosen.msi"
    local.write_bytes(b"suite")
    monkeypatch.setattr(desk_office.os.path, "samestat", lambda *_: False)
    out = Terminal()
    assert (
        install(
            **_windows_setup(tmp_path), installer=local, input_stream=Terminal("yes\n"), out=out
        )
        == 1
    )
    assert "file changed" in out.getvalue() and "Install it now?" not in out.getvalue()


@pytest.mark.parametrize("url", [None, "http://example.invalid/suite"])
def test_unavailable_download_never_prompts(tmp_path, url):
    request = _windows_setup(tmp_path)
    request["pins"]["targets"]["x86_64-pc-windows-msvc"]["url"] = url
    out = Terminal()
    assert install(**request, input_stream=Terminal("yes\n"), out=out) == 1
    assert "no pinned" in out.getvalue() and "Install it now?" not in out.getvalue()


def test_private_dispatch_asks_about_the_local_file_offline(tmp_path, monkeypatch):
    import platform
    from types import SimpleNamespace

    import desk_office_pins
    import desk_tool

    local = tmp_path / "chosen.msi"
    local.write_bytes(b"suite")
    pins = _windows_setup(tmp_path)["pins"]
    out = Terminal()
    monkeypatch.setattr(desk_tool, "WINDOWS", True)
    monkeypatch.setattr(platform, "machine", lambda: "AMD64")
    monkeypatch.setattr(desk_office_pins, "OFFICE_PINS", pins)
    monkeypatch.setattr(desk_office, "sys", SimpleNamespace(stdin=Terminal("no\n"), stderr=out))
    assert desk_tool.main("_office_setup", ["--airgapped"]) == 2
    assert "Install it now?" not in out.getvalue()
    assert desk_tool.main("_office_setup", ["--airgapped", str(local)]) == 2
    assert str(local) in out.getvalue() and "Install it now?" in out.getvalue()
    assert "https://" not in out.getvalue() and list(tmp_path.iterdir()) == [local]
