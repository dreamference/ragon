"""Unit tests for CleanBrowserInstaller, `ragon-admin browser`, and HostSafetySetup's AppArmor step."""

import hashlib
import stat
import subprocess
import zipfile
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.runner import CleanBrowserInstaller
from dreamference.runner import clean_browser_installer as installer_mod
from dreamference.vllm_server import HostSafetySetup


def _build_cft_zip(
    zip_path: Path,
    *,
    top_dir: str,
    relative_executable: str,
    extra_files: dict[str, tuple[bytes, int]] | None = None,
    symlinks: dict[str, str] | None = None,
    exec_mode: int = 0o100755,
) -> str:
    """Create a synthetic Chrome for Testing zip and return its SHA-256 hex digest."""
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        exe_info = zipfile.ZipInfo(relative_executable)
        exe_info.external_attr = exec_mode << 16
        archive.writestr(exe_info, b"#!/bin/sh\necho chrome\n")

        sibling_info = zipfile.ZipInfo(f"{top_dir}/libffmpeg.so")
        sibling_info.external_attr = 0o100644 << 16
        archive.writestr(sibling_info, b"fake-libffmpeg")

        for member_name, (payload, mode) in (extra_files or {}).items():
            info = zipfile.ZipInfo(member_name)
            info.external_attr = mode << 16
            archive.writestr(info, payload)

        for link_name, target in (symlinks or {}).items():
            info = zipfile.ZipInfo(link_name)
            info.external_attr = (stat.S_IFLNK | 0o777) << 16
            archive.writestr(info, target.encode("utf-8"))

    return hashlib.sha256(zip_path.read_bytes()).hexdigest()


def _pin_to_synthetic_archive(
    monkeypatch: pytest.MonkeyPatch,
    system: str,
    machine: str,
    sha256: str,
) -> dict[str, str]:
    pin = CleanBrowserInstaller.pin_for(system=system, machine=machine)
    assert pin is not None
    patched = dict(installer_mod.PINS)
    updated = dict(pin)
    updated["sha256"] = sha256
    norm_sys = "darwin" if system == "darwin" else "linux"
    norm_arch = (
        "arm64"
        if norm_sys == "darwin"
        else ("x86_64" if machine in ("x86_64", "amd64") else "aarch64")
    )
    patched[(norm_sys, norm_arch)] = updated
    monkeypatch.setattr(installer_mod, "PINS", patched)
    return updated


@pytest.mark.parametrize(
    ("system", "machine", "expected_key", "expected_top"),
    [
        ("linux", "aarch64", "linux-arm64", "chrome-linux-arm64"),
        ("linux", "arm64", "linux-arm64", "chrome-linux-arm64"),
        ("linux", "x86_64", "linux64", "chrome-linux64"),
        ("linux", "amd64", "linux64", "chrome-linux64"),
        ("darwin", "arm64", "mac-arm64", "chrome-mac-arm64"),
        ("darwin", "aarch64", "mac-arm64", "chrome-mac-arm64"),
    ],
)
def test_pins_cover_linux_arm64_x64_and_macos_arm64(
    system: str,
    machine: str,
    expected_key: str,
    expected_top: str,
) -> None:
    pin = CleanBrowserInstaller.pin_for(system=system, machine=machine)
    assert pin is not None
    assert pin["platform_key"] == expected_key
    assert pin["top_dir"] == expected_top
    assert len(pin["sha256"]) == 64
    assert pin["url"].startswith("https://storage.googleapis.com/chrome-for-testing-public/")


def test_unsupported_platform_returns_none_and_fails_cleanly(tmp_path: Path, capsys) -> None:
    assert CleanBrowserInstaller.pin_for(system="win32", machine="AMD64") is None
    ok = CleanBrowserInstaller.install(
        codex_home=tmp_path / ".ragon",
        system="win32",
        machine="AMD64",
    )
    assert ok is False
    assert "supported on Linux" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("system", "machine"),
    [
        ("linux", "aarch64"),
        ("linux", "x86_64"),
        ("darwin", "arm64"),
    ],
)
def test_online_install_verifies_sha256_strips_setuid_and_preserves_macos_symlinks(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys,
    system: str,
    machine: str,
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system=system, machine=machine)
    assert base_pin is not None
    symlinks = (
        {
            f"{base_pin['top_dir']}/Google Chrome for Testing.app/Contents/Frameworks/Current": "158.0.8127.107",
        }
        if system == "darwin"
        else None
    )
    extra = (
        {
            f"{base_pin['top_dir']}/chrome_sandbox": (b"helper", 0o104755),
        }
        if system == "linux"
        else None
    )
    archive_file = tmp_path / base_pin["archive_name"]
    digest = _build_cft_zip(
        archive_file,
        top_dir=base_pin["top_dir"],
        relative_executable=base_pin["relative_executable"],
        extra_files=extra,
        symlinks=symlinks,
        exec_mode=0o104755,
    )
    pin = _pin_to_synthetic_archive(monkeypatch, system, machine, digest)
    monkeypatch.setattr(CleanBrowserInstaller, "userns_restricted", classmethod(lambda cls: False))

    downloads: list[str] = []

    def fake_download(cls, url: str, destination: Path) -> None:
        downloads.append(url)
        destination.write_bytes(archive_file.read_bytes())

    monkeypatch.setattr(CleanBrowserInstaller, "_download_to_file", classmethod(fake_download))

    codex_home = tmp_path / ".ragon"
    assert (
        CleanBrowserInstaller.install(codex_home=codex_home, system=system, machine=machine) is True
    )
    assert downloads == [pin["url"]]
    assert CleanBrowserInstaller.is_installed(codex_home, system, machine) is True

    exe = CleanBrowserInstaller.executable_path(codex_home, system, machine)
    assert exe is not None and exe.is_file()
    # Setuid/setgid bits from archives are never preserved.
    assert stat.S_IMODE(exe.lstat().st_mode) == 0o755
    assert stat.S_IMODE((codex_home / "browser").lstat().st_mode) == 0o700
    assert stat.S_IMODE(CleanBrowserInstaller.bin_dir(codex_home).lstat().st_mode) == 0o700

    link = CleanBrowserInstaller.link_path(codex_home)
    assert link.is_symlink()
    assert link.resolve() == exe.resolve()

    if system == "linux":
        sandbox_helper = (
            CleanBrowserInstaller.bin_dir(codex_home) / pin["top_dir"] / "chrome_sandbox"
        )
        assert (sandbox_helper.lstat().st_mode & 0o6000) == 0
    if system == "darwin":
        fw_link = (
            CleanBrowserInstaller.bin_dir(codex_home)
            / pin["top_dir"]
            / "Google Chrome for Testing.app/Contents/Frameworks/Current"
        )
        assert fw_link.is_symlink()
        assert fw_link.readlink() == Path("158.0.8127.107")

    # Repeat install without --force makes no second network request.
    assert (
        CleanBrowserInstaller.install(codex_home=codex_home, system=system, machine=machine) is True
    )
    assert len(downloads) == 1
    out = capsys.readouterr()
    assert "--no-sandbox" not in out.out + out.err


def test_sha256_mismatch_is_refused_without_extracting_or_clobbering(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys,
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="aarch64")
    assert base_pin is not None
    bad_zip = tmp_path / "tampered.zip"
    _build_cft_zip(
        bad_zip,
        top_dir=base_pin["top_dir"],
        relative_executable=base_pin["relative_executable"],
    )

    codex_home = tmp_path / ".ragon"
    ok = CleanBrowserInstaller.install(
        archive=bad_zip,
        codex_home=codex_home,
        system="linux",
        machine="aarch64",
    )
    assert ok is False
    err = capsys.readouterr().err
    assert "does not match pinned" in err
    assert not (CleanBrowserInstaller.bin_dir(codex_home) / base_pin["top_dir"]).exists()
    assert CleanBrowserInstaller.is_installed(codex_home, "linux", "aarch64") is False


def test_airgapped_on_refuses_network_fetch_and_accepts_offline_from_archive(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys,
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="x86_64")
    assert base_pin is not None
    archive_file = tmp_path / "offline-cft.zip"
    digest = _build_cft_zip(
        archive_file,
        top_dir=base_pin["top_dir"],
        relative_executable=base_pin["relative_executable"],
    )
    _pin_to_synthetic_archive(monkeypatch, "linux", "x86_64", digest)
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
    monkeypatch.setattr(CleanBrowserInstaller, "userns_restricted", classmethod(lambda cls: False))
    monkeypatch.setattr(
        CleanBrowserInstaller,
        "_download_to_file",
        classmethod(lambda cls, *a, **k: pytest.fail("network accessed while airgapped")),
    )

    codex_home = tmp_path / ".ragon"
    assert (
        CleanBrowserInstaller.install(codex_home=codex_home, system="linux", machine="x86_64")
        is False
    )
    err = capsys.readouterr().err
    assert "/airgapped on" in err
    assert "--from" in err
    assert digest in err

    # Offline --from succeeds under /airgapped on without touching the network.
    assert (
        CleanBrowserInstaller.install(
            archive=archive_file,
            codex_home=codex_home,
            system="linux",
            machine="x86_64",
        )
        is True
    )
    assert CleanBrowserInstaller.is_installed(codex_home, "linux", "x86_64") is True

    # Re-running without --force when already installed also succeeds offline.
    assert (
        CleanBrowserInstaller.install(codex_home=codex_home, system="linux", machine="x86_64")
        is True
    )


@pytest.mark.parametrize(
    ("bad_member", "bad_symlink"),
    [
        ("../escape", None),
        ("other-root/chrome", None),
        ("/etc/passwd", None),
        ("chrome-linux64/evil-link", "../../../etc/passwd"),
        ("chrome-linux64/abs-link", "/etc/passwd"),
    ],
)
def test_archive_path_traversal_and_symlink_escape_are_refused(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    bad_member: str,
    bad_symlink: str | None,
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="x86_64")
    assert base_pin is not None
    zip_file = tmp_path / "malicious.zip"
    extra = None if bad_symlink is not None else {bad_member: (b"bad", 0o100644)}
    links = {bad_member: bad_symlink} if bad_symlink is not None else None
    digest = _build_cft_zip(
        zip_file,
        top_dir=base_pin["top_dir"],
        relative_executable=base_pin["relative_executable"],
        extra_files=extra,
        symlinks=links,
    )
    _pin_to_synthetic_archive(monkeypatch, "linux", "x86_64", digest)

    codex_home = tmp_path / ".ragon"
    assert (
        CleanBrowserInstaller.install(
            archive=zip_file,
            codex_home=codex_home,
            system="linux",
            machine="x86_64",
        )
        is False
    )
    assert CleanBrowserInstaller.is_installed(codex_home, "linux", "x86_64") is False


def test_system_candidates_exclude_confined_snap_wrapper(monkeypatch: pytest.MonkeyPatch) -> None:
    existing = {
        "/snap/bin/chromium",
        "/snap/chromium/current/usr/lib/chromium-browser/chrome",
        "/opt/google/chrome/chrome",
    }
    monkeypatch.setattr(installer_mod.Path, "is_file", lambda self: str(self) in existing)
    monkeypatch.setattr(installer_mod.os, "access", lambda path, mode: str(path) in existing)

    found = [str(p) for p in CleanBrowserInstaller.system_candidates("linux")]
    assert "/snap/bin/chromium" not in found
    assert found == [
        "/opt/google/chrome/chrome",
        "/snap/chromium/current/usr/lib/chromium-browser/chrome",
    ]


def test_cli_browser_install_setup_status_and_unknown_argument_rejection(
    monkeypatch: pytest.MonkeyPatch,
    capsys,
) -> None:
    calls: list[tuple[str, object, object]] = []

    monkeypatch.setattr(
        CleanBrowserInstaller,
        "install",
        classmethod(
            lambda cls, *, archive=None, force=False, **kw: (
                calls.append(("install", archive, force)) or True
            )
        ),
    )
    monkeypatch.setattr(
        CleanBrowserInstaller,
        "status",
        classmethod(lambda cls, **kw: calls.append(("status", None, None)) or 0),
    )

    with pytest.raises(SystemExit) as install_exit:
        DreamferenceCLIController.run_cli(["browser", "install"])
    assert install_exit.value.code == 0

    with pytest.raises(SystemExit) as setup_exit:
        DreamferenceCLIController.run_cli(["browser", "setup", "--from", "/tmp/cft.zip", "--force"])
    assert setup_exit.value.code == 0

    with pytest.raises(SystemExit) as status_exit:
        DreamferenceCLIController.run_cli(["browser", "status"])
    assert status_exit.value.code == 0

    assert calls == [
        ("install", None, False),
        ("install", "/tmp/cft.zip", True),
        ("status", None, None),
    ]

    for bad_argv in (
        ["browser", "install", "--unknown-flag"],
        ["browser", "install", "extra-word"],
        ["browser", "status", "--unknown-flag"],
        ["browser", "unknown-subcommand"],
    ):
        with pytest.raises(SystemExit) as bad_exit:
            DreamferenceCLIController.run_cli(bad_argv)
        assert bad_exit.value.code == 2
        capsys.readouterr()


def _install_fake_linux_browser(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    codex_home: Path | None = None,
) -> tuple[Path, Path]:
    home = codex_home if codex_home is not None else (Path.home() / ".ragon")
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="aarch64")
    assert base_pin is not None
    zip_file = tmp_path / "linux-arm64.zip"
    digest = _build_cft_zip(
        zip_file,
        top_dir=base_pin["top_dir"],
        relative_executable=base_pin["relative_executable"],
    )
    _pin_to_synthetic_archive(monkeypatch, "linux", "aarch64", digest)
    monkeypatch.setattr(CleanBrowserInstaller, "userns_restricted", classmethod(lambda cls: False))
    assert (
        CleanBrowserInstaller.install(
            archive=zip_file,
            codex_home=home,
            system="linux",
            machine="aarch64",
        )
        is True
    )
    exe = CleanBrowserInstaller.executable_path(home, "linux", "aarch64")
    assert exe is not None
    return home, exe


def test_host_safety_setup_stages_and_loads_apparmor_profile_for_clean_browser(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys,
) -> None:
    apparmor_dir = tmp_path / "apparmor.d"
    apparmor_dir.mkdir(mode=0o755)
    monkeypatch.setattr(installer_mod, "APPARMOR_DIR", str(apparmor_dir))
    monkeypatch.setattr(installer_mod.sys, "platform", "linux")
    monkeypatch.setattr(installer_mod.platform, "machine", lambda: "aarch64")

    _, exe = _install_fake_linux_browser(tmp_path, monkeypatch)
    monkeypatch.setattr(CleanBrowserInstaller, "userns_restricted", classmethod(lambda cls: True))

    for step_method in (
        "_sysstat_step",
        "_oom_step",
        "_swap_step",
        "_container_step",
        "_strix_halo_step",
        "_sandbox_step",
        "_wifi_step",
        "_network_retry_step",
    ):
        monkeypatch.setattr(HostSafetySetup, step_method, classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sysctl_steps", classmethod(lambda cls: []))
    monkeypatch.setattr(HostSafetySetup, "sandbox_works", classmethod(lambda cls: True))

    (step,) = HostSafetySetup.steps()
    assert step["name"] == "let the clean browser create its sandbox"
    staged_path = Path(step["commands"][0][7])
    assert staged_path.is_file()
    profile_text = staged_path.read_text(encoding="utf-8")
    assert f'profile ragon-browser "{exe}" flags=(unconfined) {{' in profile_text
    assert "  userns,\n" in profile_text
    assert "--no-sandbox" not in profile_text

    checks_before = {item["id"]: item for item in HostSafetySetup.checks()["checks"]}
    assert checks_before["browser_sandbox"]["state"] == "warn"

    ran: list[list[str]] = []

    def fake_run_as_root(cls, command: list[str], mode: str = "sudo") -> bool:
        ran.append(command)
        if command[0] == "install":
            Path(command[-1]).write_text(
                Path(command[-2]).read_text(encoding="utf-8"), encoding="utf-8"
            )
        return True

    monkeypatch.setattr(HostSafetySetup, "_run_as_root", classmethod(fake_run_as_root))
    monkeypatch.setattr(
        HostSafetySetup, "root_mode", classmethod(lambda cls, yes=False, helper=False: "sudo")
    )

    assert HostSafetySetup.setup() is True
    assert len(ran) == 2
    assert ran[1] == ["apparmor_parser", "-r", str(apparmor_dir / "ragon-browser")]
    assert HostSafetySetup.steps() == []
    checks_after = {item["id"]: item for item in HostSafetySetup.checks()["checks"]}
    assert checks_after["browser_sandbox"]["state"] == "ok"
    capsys.readouterr()


def test_apparmor_step_refuses_symlinks_untrusted_paths_and_handles_conflicting_profiles(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    apparmor_dir = tmp_path / "apparmor.d"
    apparmor_dir.mkdir(mode=0o755)
    monkeypatch.setattr(installer_mod, "APPARMOR_DIR", str(apparmor_dir))
    monkeypatch.setattr(installer_mod.sys, "platform", "linux")
    monkeypatch.setattr(installer_mod.platform, "machine", lambda: "aarch64")

    home, exe = _install_fake_linux_browser(tmp_path, monkeypatch)
    monkeypatch.setattr(CleanBrowserInstaller, "userns_restricted", classmethod(lambda cls: True))

    # 1. CODEX_HOME outside user's home is never granted an AppArmor profile.
    outside = tmp_path / "outside-home"
    outside.mkdir(mode=0o700)
    assert CleanBrowserInstaller.trusted_linux_binary(codex_home=outside, machine="aarch64") is None

    # 2. Unsafe AppArmor metacharacters are rejected by apparmor_profile_text.
    with pytest.raises(ValueError, match="Unsafe AppArmor"):
        CleanBrowserInstaller.apparmor_profile_text('/home/u/.ragon/browser/bin/"injected')

    # 3. Group-writable browser directory is refused.
    (home / "browser").chmod(0o775)
    assert CleanBrowserInstaller.linux_apparmor_step(codex_home=home, machine="aarch64") is None
    (home / "browser").chmod(0o700)

    # 4. Conflicting third-party profile attaching without `userns,` yields a manual step, not a
    # duplicate profile file.
    conflict = apparmor_dir / "custom-browser"
    conflict.write_text(f'profile custom "{exe}" {{\n  network,\n}}\n', encoding="utf-8")
    step = CleanBrowserInstaller.linux_apparmor_step(
        codex_home=home,
        machine="aarch64",
        apparmor_dir=apparmor_dir,
    )
    assert step is not None and "manual" in step and "commands" not in step

    # 5. Replacing the binary with a symlink is refused.
    conflict.unlink()
    real_copy = tmp_path / "elsewhere-chrome"
    real_copy.write_bytes(exe.read_bytes())
    real_copy.chmod(0o755)
    exe.unlink()
    exe.symlink_to(real_copy)
    assert CleanBrowserInstaller.linux_apparmor_step(codex_home=home, machine="aarch64") is None
    assert subprocess is not None
