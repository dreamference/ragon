"""Unit tests for CleanBrowserInstaller, `ragon-admin browser`, and HostSafetySetup's AppArmor step."""

import hashlib
import io
import os
import stat
import subprocess
import zipfile
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.runner import CleanBrowserInstaller
from dreamference.runner import clean_browser_installer as installer_mod
from dreamference.vllm_server import HostSafetySetup


@pytest.fixture(autouse=True)
def _no_host_macos_release(monkeypatch: pytest.MonkeyPatch) -> None:
    """The pin a test gets does not depend on the Mac it runs on."""
    monkeypatch.setattr(installer_mod.platform, "mac_ver", lambda: ("", ("", "", ""), ""))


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
    assert CleanBrowserInstaller.pin_for(system="win32", machine="ARM64") is None
    ok = CleanBrowserInstaller.install(
        codex_home=tmp_path / ".ragon",
        system="win32",
        machine="ARM64",
    )
    assert ok is False
    assert "supported on Linux" in capsys.readouterr().err


def test_windows_managed_browser_is_off_by_default(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.delenv(installer_mod.WINDOWS_MANAGED_BROWSER_ENV, raising=False)
    home = tmp_path / ".ragon"
    assert CleanBrowserInstaller.pin_for("win32", "AMD64") is None
    assert not CleanBrowserInstaller.install(codex_home=home, system="win32", machine="AMD64")
    assert not home.exists()
    assert CleanBrowserInstaller.status(codex_home=home, system="win32", machine="AMD64") == 0
    assert "No pinned clean-browser build is defined" in capsys.readouterr().out


def test_windows_managed_browser_can_install_without_a_symlink(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.setenv(installer_mod.WINDOWS_MANAGED_BROWSER_ENV, "1")
    home = tmp_path / ".ragon"
    archive = tmp_path / "chrome-win64.zip"
    pin = CleanBrowserInstaller.pin_for("win32", "AMD64")
    assert pin is not None
    assert pin["archive_name"] == archive.name
    assert pin["relative_executable"] == "chrome-win64/chrome.exe"
    assert CleanBrowserInstaller.pin_for("win32", "ARM64") is None
    digest = _build_cft_zip(
        archive, top_dir=pin["top_dir"], relative_executable=pin["relative_executable"]
    )
    monkeypatch.setitem(installer_mod.PINS, ("win32", "x86_64"), {**pin, "sha256": digest})

    assert CleanBrowserInstaller.install(
        archive=archive, codex_home=home, system="win32", machine="AMD64"
    )
    browser = CleanBrowserInstaller.bin_dir(home) / pin["relative_executable"]
    assert browser.is_file()
    assert CleanBrowserInstaller.stamp_path(home).is_file()
    assert not CleanBrowserInstaller.link_path(home).is_symlink()
    assert CleanBrowserInstaller.status(codex_home=home, system="win32", machine="AMD64") == 0
    assert (
        f"✅ Pinned clean browser ({pin['version']}): {browser}"
        in capsys.readouterr().out.splitlines()
    )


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
    if os.name != "nt":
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


@pytest.mark.parametrize(
    ("macos", "build"), [("12.3", "150.0.7871.250"), ("11.7.10", "138.0.7204.251")]
)
def test_macos_too_old_for_the_newest_browser_gets_the_newest_one_it_can_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, macos: str, build: str
) -> None:
    top_dir = "chrome-mac-arm64"
    relative = f"{top_dir}/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
    archive_file = tmp_path / "chrome.zip"
    _build_cft_zip(archive_file, top_dir=top_dir, relative_executable=relative)
    downloads: list[str] = []

    def fake_download(cls, url: str, destination: Path) -> None:
        downloads.append(url)
        destination.write_bytes(archive_file.read_bytes())

    def pinned_digest(cls, path: Path) -> str:
        return cls.pin_for(system="darwin", machine="arm64")["sha256"]

    monkeypatch.setattr(CleanBrowserInstaller, "_download_to_file", classmethod(fake_download))
    # The real pinned archives are not here: the synthetic one stands for the one asked for.
    monkeypatch.setattr(CleanBrowserInstaller, "sha256_file", classmethod(pinned_digest))
    codex_home = tmp_path / ".ragon"

    def install_on(version: str) -> str:
        monkeypatch.setattr(installer_mod.platform, "mac_ver", lambda: (version, ("", "", ""), ""))
        assert CleanBrowserInstaller.install(
            codex_home=codex_home, system="darwin", machine="arm64"
        )
        assert CleanBrowserInstaller.is_installed(codex_home, "darwin", "arm64")
        return downloads[-1].split("/")[-3]

    newest = install_on("13.0")
    assert newest == installer_mod.CHROME_FOR_TESTING_VERSION
    # The build left by an older Ragon cannot start here: it is replaced, not called installed.
    assert install_on(macos) == build
    assert len(downloads) == 2
    link = CleanBrowserInstaller.link_path(codex_home)
    assert link.resolve() == (CleanBrowserInstaller.bin_dir(codex_home) / relative).resolve()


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


def _build_ordered_zip(
    zip_path: Path,
    entries: list[tuple[str, bytes | str, int]],
) -> str:
    """Build a zip with exact member ordering (`str` payload = symlink, `bytes` = file/dir)."""
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for member_name, payload, mode in entries:
            info = zipfile.ZipInfo(member_name)
            info.external_attr = mode << 16
            raw = payload.encode("utf-8") if isinstance(payload, str) else payload
            archive.writestr(info, raw)
    return hashlib.sha256(zip_path.read_bytes()).hexdigest()


def _snapshot_tree(root: Path) -> set[Path]:
    """Return every existing or broken-symlink path under `root` without following symlinks."""
    found: set[Path] = set()
    for dirpath, dirnames, filenames in os.walk(root):
        for name in (*dirnames, *filenames):
            found.add(Path(dirpath) / name)
    return found


@pytest.mark.parametrize(
    "poc_entries",
    [
        # Exact rel11-bu31-review1.md PoC:
        # top/sub/a -> .., top/sub/a/b/l -> ../../.., top/sub/a/b/l/PWNED
        [
            ("{top}/sub/a", "..", stat.S_IFLNK | 0o777),
            ("{top}/sub/a/b/l", "../../..", stat.S_IFLNK | 0o777),
            ("{top}/sub/a/b/l/PWNED", b"escaped", 0o100644),
        ],
        # Deeper variant where the first symlink stays strictly inside top_dir ({top}/d0),
        # exercising both the os.lstat ancestry walk and Path.resolve(strict=False) checks.
        [
            ("{top}/d0/sub/a", "..", stat.S_IFLNK | 0o777),
            ("{top}/d0/sub/a/b/l", "../../../..", stat.S_IFLNK | 0o777),
            ("{top}/d0/sub/a/b/l/PWNED", b"escaped", 0o100644),
        ],
        # Write-through into an internal directory via an existing valid symlink.
        [
            ("{top}/real/keep.txt", b"keep", 0o100644),
            ("{top}/sub/alias", "../real", stat.S_IFLNK | 0o777),
            ("{top}/sub/alias/PWNED", b"through-symlink", 0o100644),
        ],
    ],
)
def test_chained_symlink_write_through_poc_is_refused_without_escaping_staging(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    poc_entries: list[tuple[str, bytes | str, int]],
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="x86_64")
    assert base_pin is not None
    top = base_pin["top_dir"]
    entries: list[tuple[str, bytes | str, int]] = [
        (base_pin["relative_executable"], b"#!/bin/sh\necho chrome\n", 0o100755),
        (f"{top}/libffmpeg.so", b"fake-libffmpeg", 0o100644),
        *[(name.format(top=top), payload, mode) for name, payload, mode in poc_entries],
    ]
    poc_zip = tmp_path / "chained-poc.zip"
    digest = _build_ordered_zip(poc_zip, entries)
    pin = _pin_to_synthetic_archive(monkeypatch, "linux", "x86_64", digest)

    # 1. Direct _extract_one_member replay (matching rel11-bu31-review1.md PoC harness).
    outer_box = tmp_path / "direct-probe"
    staging_dir = outer_box / "bin" / ".cft-stage-poc"
    staging_dir.mkdir(parents=True, mode=0o700)
    with zipfile.ZipFile(poc_zip) as archive:
        results = [
            CleanBrowserInstaller._extract_one_member(archive, info, staging_dir, top, pin)
            for info in archive.infolist()
        ]
    assert not all(results)
    outside_direct = {
        path
        for path in _snapshot_tree(outer_box)
        if path != outer_box / "bin"
        and path != staging_dir
        and not path.is_relative_to(staging_dir)
    }
    assert outside_direct == set()
    assert not (outer_box / "bin" / "PWNED").exists()
    assert not (outer_box / "PWNED").exists()

    # 2. Full CleanBrowserInstaller.install refuses cleanly, removes staging, and creates nothing outside.
    codex_home = tmp_path / "install-probe" / ".ragon"
    assert (
        CleanBrowserInstaller.install(
            archive=poc_zip,
            codex_home=codex_home,
            system="linux",
            machine="x86_64",
        )
        is False
    )
    assert CleanBrowserInstaller.is_installed(codex_home, "linux", "x86_64") is False
    bin_dir = CleanBrowserInstaller.bin_dir(codex_home)
    assert list(bin_dir.iterdir()) == []
    assert not (tmp_path / "install-probe" / "PWNED").exists()
    assert not (codex_home / "PWNED").exists()
    assert not (codex_home / "browser" / "PWNED").exists()


@pytest.mark.parametrize(
    "bad_chain",
    [
        # Reverse-order symlink-to-symlink chain: neither member traverses an existing symlink at
        # extraction time, yet once both exist s1 resolves above top_dir.
        [
            ("{top}/d0/d1/d2/d3/s1", "c/../../..", stat.S_IFLNK | 0o777),
            ("{top}/d0/d1/d2/d3/c", "../../..", stat.S_IFLNK | 0o777),
        ],
        # Mutual symlink cycle inside top_dir.
        [
            ("{top}/d0/loop_a", "loop_b", stat.S_IFLNK | 0o777),
            ("{top}/d0/loop_b", "loop_a", stat.S_IFLNK | 0o777),
        ],
    ],
)
def test_post_extract_tree_walk_refuses_delayed_symlink_escape_and_cleans_staging(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    bad_chain: list[tuple[str, str, int]],
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="x86_64")
    assert base_pin is not None
    top = base_pin["top_dir"]
    entries: list[tuple[str, bytes | str, int]] = [
        (base_pin["relative_executable"], b"#!/bin/sh\necho chrome\n", 0o100755),
        *[(name.format(top=top), target, mode) for name, target, mode in bad_chain],
    ]
    chain_zip = tmp_path / "delayed-chain.zip"
    digest = _build_ordered_zip(chain_zip, entries)
    pin = _pin_to_synthetic_archive(monkeypatch, "linux", "x86_64", digest)

    direct_stage = tmp_path / "stage-direct"
    direct_stage.mkdir(mode=0o700)
    assert CleanBrowserInstaller._extract_verified_zip(chain_zip, direct_stage, pin) is False
    assert not direct_stage.exists()

    codex_home = tmp_path / ".ragon"
    assert (
        CleanBrowserInstaller.install(
            archive=chain_zip,
            codex_home=codex_home,
            system="linux",
            machine="x86_64",
        )
        is False
    )
    assert CleanBrowserInstaller.is_installed(codex_home, "linux", "x86_64") is False
    assert list(CleanBrowserInstaller.bin_dir(codex_home).iterdir()) == []


@pytest.mark.parametrize("forward_link_first", [True, False])
def test_macos_framework_chained_relative_symlinks_inside_top_dir_succeed(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    forward_link_first: bool,
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="darwin", machine="arm64")
    assert base_pin is not None
    top = base_pin["top_dir"]
    fw_base = (
        f"{top}/Google Chrome for Testing.app/Contents/Frameworks"
        "/Google Chrome for Testing Framework.framework"
    )
    version = base_pin["version"]
    link_entries: list[tuple[str, bytes | str, int]] = [
        (f"{fw_base}/Resources", "Versions/Current/Resources", stat.S_IFLNK | 0o777),
        (f"{fw_base}/Helpers", "Versions/Current/Helpers", stat.S_IFLNK | 0o777),
        (f"{fw_base}/Versions/Current", version, stat.S_IFLNK | 0o777),
    ]
    if not forward_link_first:
        link_entries.reverse()

    entries: list[tuple[str, bytes | str, int]] = [
        (base_pin["relative_executable"], b"#!/bin/sh\necho mac-chrome\n", 0o100755),
        *link_entries,
        (f"{fw_base}/Versions/{version}/Resources/Info.plist", b"<plist/>", 0o100644),
        (f"{fw_base}/Versions/{version}/Helpers/chrome_helper", b"#!/bin/sh\n", 0o100755),
    ]
    mac_zip = tmp_path / "mac-framework.zip"
    digest = _build_ordered_zip(mac_zip, entries)
    _pin_to_synthetic_archive(monkeypatch, "darwin", "arm64", digest)

    codex_home = tmp_path / ".ragon"
    assert (
        CleanBrowserInstaller.install(
            archive=mac_zip,
            codex_home=codex_home,
            system="darwin",
            machine="arm64",
        )
        is True
    )
    unpacked_fw = CleanBrowserInstaller._win_io_path(
        CleanBrowserInstaller.bin_dir(codex_home) / fw_base
    )
    assert (unpacked_fw / "Versions/Current").is_symlink()
    assert (unpacked_fw / "Resources").is_symlink()
    assert (unpacked_fw / "Resources/Info.plist").read_bytes() == b"<plist/>"


def test_archive_download_and_uncompressed_size_guards_refuse_oversized_inputs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys,
) -> None:
    base_pin = CleanBrowserInstaller.pin_for(system="linux", machine="x86_64")
    assert base_pin is not None
    big_zip = tmp_path / "oversized.zip"
    digest = _build_cft_zip(
        big_zip,
        top_dir=base_pin["top_dir"],
        relative_executable=base_pin["relative_executable"],
        extra_files={f"{base_pin['top_dir']}/blob.bin": (b"x" * 4096, 0o100644)},
    )
    _pin_to_synthetic_archive(monkeypatch, "linux", "x86_64", digest)
    monkeypatch.setattr(CleanBrowserInstaller, "userns_restricted", classmethod(lambda cls: False))

    codex_home = tmp_path / ".ragon"

    # 1. Local --from archive larger than MAX_ARCHIVE_BYTES is refused before hashing.
    monkeypatch.setattr(installer_mod, "MAX_ARCHIVE_BYTES", 64)
    assert (
        CleanBrowserInstaller.install(
            archive=big_zip,
            codex_home=codex_home,
            system="linux",
            machine="x86_64",
        )
        is False
    )
    assert "exceeds" in capsys.readouterr().err

    # 2. Streamed and Content-Length downloads larger than MAX_ARCHIVE_BYTES abort and clean up.
    class _FakeResponse(io.BytesIO):
        def __init__(self, body: bytes, content_length: str | None = None) -> None:
            super().__init__(body)
            self.headers = {"Content-Length": content_length} if content_length is not None else {}

        def __enter__(self) -> "_FakeResponse":
            return self

        def __exit__(self, *args: object) -> None:
            self.close()

    for fake_resp in (_FakeResponse(b"y" * 256), _FakeResponse(b"y", content_length="256")):
        monkeypatch.setattr(
            installer_mod.urllib.request,
            "urlopen",
            lambda url, timeout=0, _resp=fake_resp: _resp,
        )
        assert (
            CleanBrowserInstaller.install(codex_home=codex_home, system="linux", machine="x86_64")
            is False
        )
        assert list(CleanBrowserInstaller.bin_dir(codex_home).iterdir()) == []
        capsys.readouterr()

    # 3. Archive within MAX_ARCHIVE_BYTES whose uncompressed payload exceeds MAX_UNCOMPRESSED_BYTES
    # is refused and leaves no staging directory behind.
    monkeypatch.setattr(installer_mod, "MAX_ARCHIVE_BYTES", 1024 * 1024)
    monkeypatch.setattr(installer_mod, "MAX_UNCOMPRESSED_BYTES", 1024)
    assert (
        CleanBrowserInstaller.install(
            archive=big_zip,
            codex_home=codex_home,
            system="linux",
            machine="x86_64",
        )
        is False
    )
    assert "uncompressed size exceeds" in capsys.readouterr().err
    assert list(CleanBrowserInstaller.bin_dir(codex_home).iterdir()) == []


def test_system_candidates_exclude_confined_snap_wrapper(monkeypatch: pytest.MonkeyPatch) -> None:
    existing = {
        "/snap/bin/chromium",
        "/snap/chromium/current/usr/lib/chromium-browser/chrome",
        "/opt/google/chrome/chrome",
    }
    monkeypatch.setattr(installer_mod.Path, "is_file", lambda self: self.as_posix() in existing)
    monkeypatch.setattr(
        installer_mod.os, "access", lambda path, mode: Path(path).as_posix() in existing
    )

    found = [p.as_posix() for p in CleanBrowserInstaller.system_candidates("linux")]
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


@pytest.mark.skipif(
    os.name == "nt",
    reason="Linux AppArmor profile and POSIX uid/mode ancestry check",
)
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


@pytest.mark.skipif(
    os.name == "nt",
    reason="Linux AppArmor profile and POSIX uid/mode ancestry check",
)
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


def test_macos_says_the_browser_runs_without_sandbox_confinement(capsys) -> None:
    CleanBrowserInstaller._print_linux_sandbox_hint(Path("/x/chrome"), "darwin")
    out = capsys.readouterr().out
    assert installer_mod.MACOS_NO_SANDBOX_NOTE in out
    assert "without the sandbox confinement" in out
    CleanBrowserInstaller._print_linux_sandbox_hint(Path("/x/chrome"), "windows")
    assert capsys.readouterr().out == ""
    admin_doc = (
        Path(__file__).resolve().parent.parent / "docs" / "reference" / "admin.md"
    ).read_text(encoding="utf-8")
    assert installer_mod.MACOS_NO_SANDBOX_NOTE in admin_doc
