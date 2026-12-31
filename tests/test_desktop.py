"""The desktop app's shell.

The desktop app's shell (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md): what `ragon-admin
desktop` builds and installs, and what the Electron project must keep.
"""

import contextlib
import json
import os
import re
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.chat import DesktopInstaller, DesktopRunner
from dreamference.chat.desktop_runner import DESKTOP_PROJECT_DIR, ELECTRON_DIR, UI_DIR
from dreamference.chat.speech_native import FILE_FIELD, PROMPT_FIELD
from dreamference.chat.speech_sidecar import STT_MODEL

ELECTRON = Path(ELECTRON_DIR)


def app_config() -> dict:
    with Path(ELECTRON / "app.json").open(encoding="utf-8") as handle:
        return json.load(handle)


def electron_sources() -> str:
    # desktop/shared holds the modules the editor extension's host loads too (the policy filter).
    sources = [
        *sorted((ELECTRON / "src").glob("*.ts")),
        *sorted((ELECTRON.parent / "shared").glob("*.ts")),
    ]
    return "\n".join(path.read_text(encoding="utf-8") for path in sources)


def test_voice_upload_matches_the_speech_sidecar() -> None:
    voice = (ELECTRON / "src" / "voice.ts").read_text(encoding="utf-8")
    model = re.search(
        r"""^export const SPEECH_MODEL\s*=\s*["']([^"']+)["'];""", voice, re.MULTILINE
    )
    assert model is not None, "voice.ts must declare SPEECH_MODEL"
    assert model[1] == STT_MODEL, f"Desktop sends {model[1]!r}, sidecar serves {STT_MODEL!r}"

    # The native handler names the audio and prompt fields. The Speaches API also
    # accepts model and response_format; the native handler always returns JSON.
    fields = re.findall(r"""\bform\.append\(\s*["']([^"']+)["']\s*,""", voice)
    expected_fields = {FILE_FIELD, PROMPT_FIELD, "model", "response_format"}
    assert set(fields) == expected_fields, f"Desktop sends multipart fields {fields!r}"


def test_the_app_names_one_window_and_no_web_page():
    # Ask (the menu's former Chat) is a view of the app window, served from app:// with the
    # policy layer in the main process (specs/DREAMFERENCE_RAGON_ASK.md §18.6): no window on
    # `ragon web`.
    config = app_config()
    assert "chat" not in config and "work" in config and "csp" in config
    assert config["productName"] == "Ragon"
    assert config["identifier"] == "dev.dreamference.ragon"
    assert config["command"] == "ragon-app" and config["scheme"] == "ragon"


def test_bundle_icons_exist_at_the_sizes_the_package_names():
    # The icon set is rendered from the same mark as the favicon, so a missing size means the
    # launcher entry falls back to a blank square. `icon.png` is the .deb's and the packager's;
    # 32x32 is the tray's.
    for name in ("icon.png", "32x32.png", "128x128.png", "128x128@2x.png"):
        assert (ELECTRON / "icons" / name).is_file(), name


def test_the_windows_icon_holds_every_size_windows_draws_and_the_installer_is_dpi_aware():
    # forge.config.js writes resources/icon.ico from ICO_IMAGES: each entry must be a PNG of the size
    # its directory entry declares, and together they cover 16 to 48 (small icons at 100-300 %
    # scaling), 64 and 256, so Windows never scales a 32- or 128-pixel image to fit.
    forge = (ELECTRON / "forge.config.js").read_text(encoding="utf-8")
    listed = re.search(r"const ICO_IMAGES = \[(.*?)\n\];", forge, re.S).group(1)
    entries = [(name, int(size)) for name, size in re.findall(r'\["([^"]+)", (\d+)\]', listed)]
    assert {size for _name, size in entries} >= {16, 20, 24, 32, 40, 48, 64, 256}
    for name, size in entries:
        data = (ELECTRON / "icons" / name).read_bytes()
        assert data[:8] == b"\x89PNG\r\n\x1a\n", name
        assert int.from_bytes(data[16:20], "big") == int.from_bytes(data[20:24], "big") == size, (
            name
        )
    # The installer's own window is drawn at the display's scaling, not stretched from 96 DPI.
    assert "\nManifestDPIAware true\n" in (ELECTRON / "windows" / "installer.nsi").read_text(
        encoding="utf-8"
    )


def test_electron_is_pinned_exactly_and_stock():
    # The Codex app runs on the upstream vendor's own Electron build; Ragon runs the published
    # one, pinned to a patch release and bumped deliberately (§3, decision 2).
    with Path(ELECTRON / "package.json").open(encoding="utf-8") as handle:
        package = json.load(handle)
    assert package["devDependencies"]["electron"] == "42.11.11"
    assert package["main"] == ".vite/build/early-bootstrap.cjs"
    with Path(UI_DIR / "package.json").open(encoding="utf-8") as handle:
        assert not any(
            name.startswith("@tauri-apps") for name in json.load(handle)["devDependencies"]
        )


def test_no_gpu_flags_no_toolkit_environment_no_sandbox_switch():
    # Electron's defaults, as the Codex app runs (§3, decision 1): the WebKitGTK workarounds died
    # with the Tauri shell, and Chromium's sandbox stays on.
    source = electron_sources()
    for forbidden in (
        "WEBKIT_",
        "GTK_THEME",
        "disable-gpu",
        "ignore-gpu-blocklist",
        "no-sandbox",
        "analytics-default-enabled",
    ):
        assert forbidden not in source, forbidden
    assert (
        "sandbox: true" in source
        and "nodeIntegration: false" in source
        and "contextIsolation: true" in source
    )


def test_the_egress_switches_are_always_applied():
    # What keeps Chromium quiet on the network (§3, decision 6).
    egress = (ELECTRON / "src" / "egress.ts").read_text(encoding="utf-8")
    for switch in (
        "disable-background-networking",
        "disable-component-update",
        "AutofillServerCommunication",
        "NetworkTimeServiceQuerying",
        "MediaRouter",
    ):
        assert switch in egress, switch
    bootstrap = (ELECTRON / "src" / "early-bootstrap.ts").read_text(encoding="utf-8")
    assert "applySwitches()" in bootstrap


def test_the_fuses_are_the_codex_apps():
    forge = (ELECTRON / "forge.config.js").read_text(encoding="utf-8")
    for fuse, state in (
        ("RunAsNode", "false"),
        ("EnableNodeOptionsEnvironmentVariable", "false"),
        ("EnableNodeCliInspectArguments", "false"),
        ("GrantFileProtocolExtraPrivileges", "false"),
        ("EnableCookieEncryption", "true"),
        ("EnableEmbeddedAsarIntegrityValidation", "true"),
        ("OnlyLoadAppFromAsar", "true"),
        ("WasmTrapHandlers", "true"),
    ):
        assert f"[FuseV1Options.{fuse}]: {state}" in forge, fuse
    # No SUID sandbox helper is shipped and none of the Codex app's extras are depended on.
    assert '"chrome-sandbox"' in forge
    assert "libtss2" not in forge and "libusb" not in forge


def test_the_package_writes_the_apparmor_profile_and_the_command():
    # Ubuntu refuses the user namespace Chromium's sandbox needs to programs without a profile;
    # the .deb's postinst writes one for the binary, the Codex app's shape, and `ragon-app`.
    postinst = (ELECTRON / "linux" / "postinst").read_text(encoding="utf-8")
    assert 'profile ragon "/usr/lib/ragon/Ragon" flags=(unconfined) {' in postinst
    assert "userns," in postinst
    assert "cat > /usr/bin/ragon-app" in postinst and 'exec /usr/lib/ragon/Ragon "$@"' in postinst
    prerm = (ELECTRON / "linux" / "prerm").read_text(encoding="utf-8")
    assert "apparmor_parser -R" in prerm and "rm -f /usr/bin/ragon-app" in prerm


def test_the_checkouts_profile_has_the_same_shape():
    profile = DesktopInstaller.apparmor_profile(["/opt/a/electron", "/opt/b/Ragon"])
    assert 'profile ragon-desktop-dev "/opt/a/electron" flags=(unconfined) {' in profile
    assert 'profile ragon-desktop-dev-1 "/opt/b/Ragon" flags=(unconfined) {' in profile
    assert profile.count("userns,") == 2


def test_run_stops_when_the_packages_cannot_be_installed():
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=False),
        patch("subprocess.call") as call,
    ):
        assert DesktopRunner.run() == 1
        call.assert_not_called()


@pytest.mark.skipif(sys.platform == "win32", reason="AppArmor profile installation is Linux-only")
def test_install_writes_the_profile_only_where_a_binary_has_none():
    # The one step that changes the machine outside this user's home, and only when needed.
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "binary_path", return_value=None),
        patch.object(DesktopRunner, "dev_binaries", return_value=["/opt/electron"]),
        patch.object(DesktopInstaller, "uncovered", return_value=[]),
        patch.object(DesktopInstaller, "install_apparmor_profile") as profile,
    ):
        assert DesktopRunner.install() == 0
        profile.assert_not_called()
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "binary_path", return_value=None),
        patch.object(
            DesktopRunner,
            "dev_binaries",
            return_value=["/opt/electron", "/opt/out/Ragon-linux-arm64/Ragon"],
        ),
        patch.object(
            DesktopInstaller, "uncovered", return_value=["/opt/out/Ragon-linux-arm64/Ragon"]
        ),
        patch.object(
            DesktopInstaller,
            "covering_profile",
            side_effect=lambda binary: (
                "/etc/apparmor.d/ragon-desktop-dev" if binary == "/opt/electron" else None
            ),
        ),
        patch.object(DesktopInstaller, "install_apparmor_profile", return_value=True) as profile,
    ):
        assert DesktopRunner.install() == 0
        # The checkout's profile is rewritten whole: what it named before, and what it lacked.
        profile.assert_called_once_with(["/opt/electron", "/opt/out/Ragon-linux-arm64/Ragon"])


@pytest.mark.skipif(sys.platform == "win32", reason="AppArmor profile installation is Linux-only")
def test_install_leaves_a_binary_another_profile_names():
    # An unpacked build's own profile (or the .deb's) already attaches to it; a second profile
    # with the same attachment would conflict.
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "binary_path", return_value=None),
        patch.object(
            DesktopRunner,
            "dev_binaries",
            return_value=["/opt/electron", "/opt/out/Ragon-linux-arm64/Ragon"],
        ),
        patch.object(DesktopInstaller, "uncovered", return_value=["/opt/electron"]),
        patch.object(
            DesktopInstaller,
            "covering_profile",
            side_effect=lambda binary: (
                None if binary == "/opt/electron" else "/etc/apparmor.d/ragon-unpacked"
            ),
        ),
        patch.object(DesktopInstaller, "install_apparmor_profile", return_value=False) as profile,
    ):
        # A profile that could not be written fails the install.
        assert DesktopRunner.install() == 1
        profile.assert_called_once_with(["/opt/electron"])


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="Linux packaged binary path and AppArmor profile generation are Linux-only",
)
def test_the_packaged_binary_is_covered_before_it_is_built(tmp_path):
    # `desktop install` runs before the first `desktop run` packages the app; the profile it
    # wrote named npm's electron only, so the binary the launcher starts died with "No usable
    # sandbox!". The packaged path is predicted, by the packager's arch names.
    electron = tmp_path / "node_modules" / "electron" / "dist" / "electron"
    electron.parent.mkdir(parents=True)
    electron.write_bytes(b"")
    with (
        patch("dreamference.chat.desktop_runner.ELECTRON_DIR", tmp_path),
        patch("platform.machine", return_value="aarch64"),
    ):
        assert DesktopRunner.packaged_binary_path() == str(
            tmp_path / "out" / "Ragon-linux-arm64" / "Ragon"
        )
        assert DesktopRunner.dev_binaries() == [
            str(electron),
            str(tmp_path / "out" / "Ragon-linux-arm64" / "Ragon"),
        ]
    with (
        patch("dreamference.chat.desktop_runner.ELECTRON_DIR", tmp_path),
        patch("platform.machine", return_value="x86_64"),
    ):
        assert DesktopRunner.packaged_binary_path().endswith("/out/Ragon-linux-x64/Ragon")
    # The profile is written for a path that does not exist yet: AppArmor attaches it at exec.
    with patch("shutil.which", return_value="/usr/bin/x"), patch("subprocess.run") as run:
        run.return_value.returncode = 0
        assert (
            DesktopInstaller.install_apparmor_profile(
                [str(tmp_path / "out" / "Ragon-linux-arm64" / "Ragon")]
            )
            is True
        )
    assert f'"{tmp_path}/out/Ragon-linux-arm64/Ragon"' in run.call_args_list[0].kwargs["input"]


def test_a_profile_is_found_by_the_binary_it_names(tmp_path):
    profiles = tmp_path / "apparmor.d"
    (profiles / "abstractions").mkdir(parents=True)
    (profiles / "ragon").write_text(
        'profile ragon "/usr/lib/ragon/Ragon" flags=(unconfined) {\n  userns,\n}\n',
        encoding="utf-8",
    )
    (profiles / "other").write_text('profile other "/opt/Other/Ragon" {\n}\n', encoding="utf-8")
    sysctl = tmp_path / "restrict"
    sysctl.write_text("1\n", encoding="utf-8")
    with (
        patch("dreamference.chat.desktop_installer.APPARMOR_DIR", str(profiles)),
        patch("dreamference.chat.desktop_installer.USERNS_SYSCTL", str(sysctl)),
    ):
        assert DesktopInstaller.covering_profile("/usr/lib/ragon/Ragon") == str(profiles / "ragon")
        # A profile without `userns,` grants nothing; a path that is only a prefix is not a match.
        assert DesktopInstaller.covering_profile("/opt/Other/Ragon") is None
        assert DesktopInstaller.covering_profile("/usr/lib/ragon/Might") is None
        assert DesktopInstaller.uncovered(["/usr/lib/ragon/Ragon", "/opt/x/Ragon"]) == [
            "/opt/x/Ragon"
        ]
        sysctl.write_text("0\n", encoding="utf-8")
        # Where the kernel does not restrict user namespaces, nothing needs a profile.
        assert DesktopInstaller.userns_restricted() is False
        assert DesktopInstaller.uncovered(["/opt/x/Ragon"]) == []
    with patch("dreamference.chat.desktop_installer.APPARMOR_DIR", str(tmp_path / "missing")):
        assert DesktopInstaller.covering_profile("/usr/lib/ragon/Ragon") is None


def test_run_says_when_the_packaged_binary_has_no_profile(capsys):
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "copy_bundled_binaries", return_value=True),
        patch.object(DesktopRunner, "_npm", return_value=True),
        patch.object(DesktopRunner, "binary_path", return_value="/opt/out/Ragon-linux-arm64/Ragon"),
        patch.object(DesktopRunner, "install_desktop_entry"),
        patch.object(DesktopRunner, "clear_webview_cache"),
        patch.object(DesktopInstaller, "uncovered", side_effect=lambda binaries: list(binaries)),
        patch("subprocess.call", return_value=0) as call,
    ):
        # Still opened: from PyCharm's terminal (a permissive profile) it starts anyway.
        assert DesktopRunner.run() == 0
    out = capsys.readouterr().out
    assert "/opt/out/Ragon-linux-arm64/Ragon" in out and "No usable sandbox!" in out
    assert "`ragon-admin desktop install`" in out
    assert call.call_args[0][0] == ["/opt/out/Ragon-linux-arm64/Ragon"]


def test_the_profile_install_is_announced_before_sudo_runs(capsys):
    with patch("shutil.which", return_value="/usr/bin/x"), patch("subprocess.run") as run:
        run.return_value.returncode = 0
        assert (
            DesktopInstaller.install_apparmor_profile([os.fspath(Path(__file__).absolute())])
            is True
        )
    out = capsys.readouterr().out
    assert "sudo tee /etc/apparmor.d/ragon-desktop-dev" in out
    assert run.call_args_list[0].args[0][:2] == ["sudo", "tee"]
    assert run.call_args_list[1].args[0][:2] == ["sudo", "apparmor_parser"]


def test_build_does_not_require_the_server():
    # Ask is served by the bundled `ragon` itself, so there is nothing to fetch at build time.
    commands = []
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "copy_bundled_binaries", return_value=True),
        patch.object(DesktopRunner, "install_desktop_entry"),
        patch.object(
            DesktopRunner,
            "_npm",
            side_effect=lambda args, cwd: commands.append((args, cwd)) or True,
        ),
    ):
        assert DesktopRunner.build() == 0
    assert commands == [(["run", "make"], ELECTRON_DIR)]


def test_build_needs_the_agent_it_bundles():
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "copy_bundled_binaries", return_value=False),
        patch.object(DesktopRunner, "_npm") as npm,
    ):
        assert DesktopRunner.build() == 1
        npm.assert_not_called()


def test_the_bundled_binaries_come_from_the_installed_build(tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name in ("ragon", "codex-code-mode-host"):
        (bin_dir / name).write_bytes(b"#!/bin/sh\n")
    resources = tmp_path / "resources"
    with (
        patch(
            "dreamference.runner.codex_branded_builder.CodexBrandedBuilder.executable_path",
            return_value=str(bin_dir / "ragon"),
        ),
        patch("dreamference.chat.desktop_runner.RESOURCES_DIR", resources),
        patch("shutil.which", return_value=None),
    ):
        assert DesktopRunner.copy_bundled_binaries() is True
    assert sorted(p.name for p in resources.iterdir()) == ["codex-code-mode-host", "ragon"]
    (bin_dir / "ragon").unlink()
    with (
        patch(
            "dreamference.runner.codex_branded_builder.CodexBrandedBuilder.executable_path",
            return_value=str(bin_dir / "ragon"),
        ),
        patch("dreamference.chat.desktop_runner.RESOURCES_DIR", resources),
    ):
        assert DesktopRunner.copy_bundled_binaries() is False


def test_desktop_runner_copy_bundled_binaries_rides_along_with_a_rg_on_path(tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name in ("ragon", "codex-code-mode-host"):
        (bin_dir / name).write_bytes(b"#!/bin/sh\n")
    resources = tmp_path / "resources"
    rg = tmp_path / "rg"
    rg.write_bytes(b"#!/bin/sh\n")
    with (
        patch(
            "dreamference.runner.codex_branded_builder.CodexBrandedBuilder.executable_path",
            return_value=str(bin_dir / "ragon"),
        ),
        patch("dreamference.chat.desktop_runner.RESOURCES_DIR", resources),
        patch("shutil.which", side_effect=lambda name: str(rg) if name == "rg" else None),
    ):
        assert DesktopRunner.copy_bundled_binaries() is True
    assert sorted(p.name for p in resources.iterdir()) == ["codex-code-mode-host", "ragon", "rg"]


def test_a_rustup_installed_this_run_is_put_on_path():
    # The Codex build shares this helper: rustup writes to ~/.cargo/bin without touching the PATH
    # of the shell that ran it.
    from dreamference.chat.desktop_installer import CARGO_BIN

    with (
        patch("pathlib.Path.is_dir", return_value=True),
        patch.dict(os.environ, {"PATH": "/usr/bin"}, clear=False),
    ):
        environment = DesktopRunner._environment()

    assert environment["PATH"].startswith(CARGO_BIN)


def test_cargo_is_found_in_the_rustup_location_as_well_as_on_path():
    from dreamference.chat.desktop_installer import CARGO_BIN

    with (
        patch("pathlib.Path.is_file", return_value=True),
        patch("os.access", return_value=True),
    ):
        assert DesktopInstaller.cargo_path() == os.fspath(Path(CARGO_BIN, "cargo"))


def test_the_toolchain_is_node_only():
    with (
        patch.object(DesktopInstaller, "node_version", return_value=(22, 13)),
        patch("shutil.which", return_value="/usr/bin/npm"),
    ):
        assert DesktopInstaller.missing_prerequisites() == []
    with (
        patch.object(DesktopInstaller, "node_version", return_value=(24, 0)),
        patch("shutil.which", return_value="/usr/bin/npm"),
    ):
        assert DesktopInstaller.missing_prerequisites() == []
    # Electron Forge 8 declares node >= 22.13.0: an earlier 22 is not enough.
    with (
        patch.object(DesktopInstaller, "node_version", return_value=(22, 12)),
        patch("shutil.which", return_value="/usr/bin/npm"),
    ):
        assert DesktopInstaller.missing_prerequisites() == ["node"]
    with (
        patch.object(DesktopInstaller, "node_version", return_value=(18, 20)),
        patch("shutil.which", return_value=None),
    ):
        assert DesktopInstaller.missing_prerequisites() == ["node", "npm"]


def test_the_deb_needs_dpkg_and_no_fakeroot():
    # Forge 8's deb maker runs `dpkg-deb --root-owner-group` itself: fakeroot is not asked for.
    present = {"npm", "dpkg", "dpkg-deb"}

    def which(name):
        return f"/usr/bin/{name}" if name in present else None

    with (
        patch.object(DesktopInstaller, "node_version", return_value=(22, 13)),
        patch("shutil.which", side_effect=which),
    ):
        assert DesktopInstaller.missing_prerequisites(build=True) == []
    present.discard("dpkg-deb")
    with (
        patch.object(DesktopInstaller, "node_version", return_value=(22, 13)),
        patch("shutil.which", side_effect=which),
    ):
        assert DesktopInstaller.missing_prerequisites(build=True) == ["dpkg"]
        assert DesktopInstaller.missing_prerequisites() == []


def test_the_node_floor_is_forge_s_own():
    # MIN_NODE_VERSION repeats the `engines` field of the Forge CLI the lockfile pins.
    from dreamference.chat.desktop_installer import MIN_NODE_VERSION

    lock = json.loads((ELECTRON / "package-lock.json").read_text(encoding="utf-8"))
    engines = lock["packages"]["node_modules/@electron-forge/cli"]["engines"]["node"]
    assert engines == ">= {}.{}.0".format(*MIN_NODE_VERSION)


def test_node_version_reads_major_and_minor():
    from types import SimpleNamespace

    with (
        patch("shutil.which", return_value="/usr/bin/node"),
        patch("subprocess.run", return_value=SimpleNamespace(stdout="v22.13.1\n")),
    ):
        assert DesktopInstaller.node_version() == (22, 13)
    with (
        patch("shutil.which", return_value="/usr/bin/node"),
        patch("subprocess.run", return_value=SimpleNamespace(stdout="garbage\n")),
    ):
        assert DesktopInstaller.node_version() is None


def test_desktop_entry_matches_the_window_class_gnome_sees():
    # GNOME resolves a running window to its entry through WM_CLASS; with no match it shows an
    # unnamed generic icon in the dock. Electron takes the class from `app.setName`.
    from dreamference.chat.desktop_runner import DESKTOP_ENTRY_NAME, WINDOW_CLASS

    assert WINDOW_CLASS == "Ragon"
    assert DESKTOP_ENTRY_NAME == "ragon-app.desktop"
    bootstrap = (ELECTRON / "src" / "early-bootstrap.ts").read_text(encoding="utf-8")
    assert "app.setName(appConfig.productName)" in bootstrap


def test_registration_writes_the_entry_and_the_icon(tmp_path):
    from dreamference.chat import desktop_runner

    entries, icons = tmp_path / "applications", tmp_path / "icons"
    entries.mkdir()
    icons.mkdir()
    with (
        patch.object(desktop_runner, "DESKTOP_ENTRY_DIR", str(entries)),
        patch.object(desktop_runner, "ICON_DIR", str(icons)),
        patch.object(DesktopRunner, "binary_path", return_value="/opt/Ragon"),
        patch("subprocess.run"),
    ):
        assert DesktopRunner.install_desktop_entry() is True

    assert sorted(p.name for p in entries.iterdir()) == ["ragon-app.desktop"]
    # The app's own mark is the icon.
    assert [p.name for p in icons.iterdir()] == ["ragon-app.png"]
    assert (icons / "ragon-app.png").read_bytes() == desktop_runner.APP_ICON_SOURCE.read_bytes()
    entry = (entries / "ragon-app.desktop").read_text(encoding="utf-8")
    assert "Exec=/opt/Ragon %U\n" in entry and "MimeType=x-scheme-handler/ragon;" in entry


def test_a_checkout_path_with_spaces_is_quoted_in_the_launcher_entry(tmp_path):
    # The Exec key splits on spaces: unquoted, `/home/u/My Projects/…` launched `/home/u/My`.
    from dreamference.chat import desktop_runner

    entries, icons = tmp_path / "applications", tmp_path / "icons"
    with (
        patch.object(desktop_runner, "DESKTOP_ENTRY_DIR", str(entries)),
        patch.object(desktop_runner, "ICON_DIR", str(icons)),
        patch.object(DesktopRunner, "binary_path", return_value="/home/u/My Projects/100%/Ragon"),
        patch("subprocess.run"),
    ):
        assert DesktopRunner.install_desktop_entry() is True
    entry = (entries / "ragon-app.desktop").read_text(encoding="utf-8")
    assert 'Exec="/home/u/My Projects/100%%/Ragon" %U\n' in entry
    # Quotes, dollars, backticks and backslashes are escaped inside the quotes, then the
    # backslashes once more as the key is a string (Desktop Entry Specification, "Exec key").
    assert DesktopRunner.exec_argument('/a b/$x"`\\y') == '"/a b/\\\\$x\\\\"\\\\`\\\\\\\\y"'
    assert DesktopRunner.exec_argument("/opt/Ragon") == "/opt/Ragon"


def test_desktop_entry_is_not_written_before_anything_is_built():
    # The Exec line has to point at a binary; on a first run there is not one yet.
    with (
        patch.object(DesktopRunner, "binary_path", return_value=None),
        patch("builtins.open") as opened,
    ):
        assert DesktopRunner.install_desktop_entry() is False
        opened.assert_not_called()


def test_entry_exec_carries_no_environment():
    # A launcher-started window behaves exactly like one started from a shell.
    import inspect

    source = inspect.getsource(DesktopRunner.install_desktop_entry)
    assert "Exec={cls.exec_argument(binary)} %U" in source
    assert "WEBKIT_DISABLE_DMABUF_RENDERER" not in source


def test_cache_is_cleared_without_signing_the_user_out():
    # Only Chromium's HTTP cache goes -- `Cookies` sits beside it.
    from dreamference.chat.desktop_runner import WEBVIEW_CACHE_DIR_NAME

    assert WEBVIEW_CACHE_DIR_NAME == "Cache"
    with (
        patch.object(DesktopRunner, "_app_identifier", return_value="dev.dreamference.ragon"),
        patch("pathlib.Path.is_dir", return_value=True),
        patch("shutil.rmtree") as rmtree,
    ):
        assert DesktopRunner.clear_webview_cache() is True

    removed = rmtree.call_args[0][0]
    assert removed.endswith(os.fspath(Path("dev.dreamference.ragon", "Cache")))
    assert "Cookies" not in removed
    # The launcher's `ragon app` empties the same folder.
    app_rs = (Path(DESKTOP_PROJECT_DIR).parent / "ragon-rs" / "src" / "app.rs").read_text(
        encoding="utf-8"
    )
    assert 'const WEBVIEW_CACHE_DIR: &str = "Cache";' in app_rs


def test_identifier_comes_from_the_app_config():
    # Repeating it here would let the data directory drift from the one the app really uses.
    assert DesktopRunner._app_identifier() == "dev.dreamference.ragon"
    bootstrap = (ELECTRON / "src" / "early-bootstrap.ts").read_text(encoding="utf-8")
    assert "dataFolder(process.platform, process.env, appConfig.identifier)" in bootstrap
    assert 'app.setPath("userData", data)' in bootstrap
    # Off Windows the folder is still `~/.local/share/<identifier>`, where this runner empties the
    # cache (data-folder.ts; the cases both it and `ragon app` are tested against).
    rule = (ELECTRON / "src" / "data-folder.ts").read_text(encoding="utf-8")
    assert 'joined(home, false, [".local", "share", identifier])' in rule
    vectors = json.loads(
        (ELECTRON.parent.parent / "ragon-rs" / "vectors" / "app-data-folder.json").read_text(
            encoding="utf-8"
        )
    )
    assert vectors["identifier"] == DesktopRunner._app_identifier()
    linux = [case for case in vectors["cases"] if case["platform"] == "linux" and case["expected"]]
    assert any(
        case["expected"]
        == case["env"]["HOME"].rstrip("/") + "/.local/share/" + vectors["identifier"]
        for case in linux
    )


def test_window_background_is_painted_rather_than_left_black():
    # A repaint gap shows the window's own background: the page paints its canvas itself, and the
    # window's background is the theme's canvas (theme.ts, DESKTOP_PARITY item 11), never left black
    # or white in the other theme.
    styles = (ELECTRON.parents[1] / "ragon-rs" / "web" / "static" / "design.css").read_text(
        encoding="utf-8"
    )
    assert "body { background: var(--canvas); }" in styles
    assert "--canvas: #ffffff;" in styles
    assert ':root[data-theme="dark"] {' in styles
    theme = (ELECTRON / "src" / "theme.ts").read_text(encoding="utf-8")
    assert 'CANVAS: Record<Theme, string> = { light: "#ffffff", dark: "#181818" }' in theme
    assert "--canvas: #181818;" in styles
    work = (ELECTRON / "src" / "work.ts").read_text(encoding="utf-8")
    assert "...windowColours(options.theme)," in work


def test_ragon_web_paints_the_stored_theme_before_the_page_runs():
    # In a browser `ragon web`'s bridge.js sets html[data-theme] before the first paint (DESKTOP_PARITY
    # item 11): the choice the Appearance settings kept in localStorage, under the key prefs.ts uses.
    bridge = (ELECTRON.parent.parent / "ragon-rs" / "web" / "static" / "bridge.js").read_text(
        encoding="utf-8"
    )
    prefs = (ELECTRON.parent / "ui" / "src" / "prefs.ts").read_text(encoding="utf-8")
    assert 'export const STORAGE_KEY = "ragon.prefs";' in prefs
    assert 'localStorage.getItem("ragon.prefs")' in bridge
    # A browser without an account saves under its own key (bug #5922).
    assert 'localStorage.getItem("ragon.prefs.browser")' in bridge
    assert "document.documentElement.dataset.theme = chosen ||" in bridge


def test_run_packages_the_app_and_opens_the_packaged_binary():
    # Not `electron-forge start`: Work's page is served by app:// from the built renderer, which a
    # dev server run does not produce; the window that opens is the one the .deb ships.
    commands = []
    with (
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopInstaller, "uncovered", return_value=[]),
        patch.object(DesktopRunner, "copy_bundled_binaries", return_value=True),
        patch.object(
            DesktopRunner, "_npm", side_effect=lambda args, cwd: commands.append(args) or True
        ),
        patch.object(DesktopRunner, "binary_path", return_value="/opt/out/Ragon-linux-arm64/Ragon"),
        patch.object(DesktopRunner, "install_desktop_entry"),
        patch.object(DesktopRunner, "clear_webview_cache"),
        patch("subprocess.call", return_value=0) as call,
    ):
        assert DesktopRunner.run() == 0
    assert commands == [["run", "package"]]
    assert call.call_args[0][0] == ["/opt/out/Ragon-linux-arm64/Ragon"]


def test_works_page_is_served_from_the_built_renderer_in_every_mode():
    main = (ELECTRON / "src" / "main.ts").read_text(encoding="utf-8")
    assert 'serve(path.join(__dirname, "..", "renderer", "main_window"));' in main
    assert "MAIN_WINDOW_VITE_DEV_SERVER_URL" not in main
    # The tray's icon is read from the asar, where the icons are packed.
    assert 'installTray(path.join(__dirname, "..", "..", "icons")' in main
    assert "app.asar.unpacked/icons" not in main


def test_packages_are_installed_again_when_the_lock_file_changes(tmp_path):
    # `ragon-admin desktop build`: desktop/electron's node_modules predated smol-toml,
    # which package-lock.json had gained, and Rolldown could not resolve it. The install now
    # leaves the lock file's hash in node_modules and runs `npm ci` again when the hash differs.
    from unittest.mock import patch

    import dreamference.chat.desktop_runner as runner_module

    ui, electron = tmp_path / "ui", tmp_path / "electron"
    for project in (ui, electron):
        project.mkdir()
        (project / "package-lock.json").write_text('{"packages": {}}', encoding="utf-8")
    calls = []

    def fake_npm(args, cwd):
        calls.append(Path(cwd).name)
        (Path(cwd) / "node_modules").mkdir(exist_ok=True)
        return True

    with (
        patch.object(runner_module, "UI_DIR", ui),
        patch.object(runner_module, "ELECTRON_DIR", electron),
        patch.object(DesktopRunner, "_npm", side_effect=fake_npm),
    ):
        assert DesktopRunner.install_packages() is True
        assert calls == ["ui", "electron"]
        assert DesktopRunner.packages_current(ui) and DesktopRunner.packages_current(electron)
        # Nothing changed: no install.
        assert DesktopRunner.install_packages() is True
        assert calls == ["ui", "electron"]
        # A dependency added to the app's lock file: that project alone is installed again.
        (electron / "package-lock.json").write_text(
            '{"packages": {"node_modules/smol-toml": {}}}', encoding="utf-8"
        )
        assert not DesktopRunner.packages_current(electron)
        assert DesktopRunner.install_packages() is True
        assert calls == ["ui", "electron", "electron"]
    # A node_modules from before the stamp counts as stale once.
    old = tmp_path / "old"
    (old / "node_modules").mkdir(parents=True)
    (old / "package-lock.json").write_text("{}", encoding="utf-8")
    assert not DesktopRunner.packages_current(old)


SANDBOX_SCRIPT = ELECTRON / "linux" / "install-sandbox-profile.sh"


def _unpacked(tmp_path: Path) -> Path:
    """An unpacked build: the binary and, beside it, the script the postPackage hook puts there."""
    folder = tmp_path / "Ragon-linux-arm64"
    folder.mkdir()
    (folder / "Ragon").write_bytes(b"#!/bin/sh\n")
    (folder / "Ragon").chmod(0o755)
    script = folder / "install-sandbox-profile.sh"
    script.write_bytes(SANDBOX_SCRIPT.read_bytes())
    script.chmod(0o755)
    return folder


def _script_env(tmp_path: Path, restricted: bool) -> dict:
    """The script's environment: scratch profiles and sysctl, and stand-ins for sudo and apparmor_parser."""
    profiles = tmp_path / "apparmor.d"
    profiles.mkdir(exist_ok=True)
    sysctl = tmp_path / "restrict"
    sysctl.write_text("1\n" if restricted else "0\n", encoding="utf-8")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    log = tmp_path / "root.log"
    # The stand-in sudo runs nothing as root: it records its arguments and what it was fed.
    (bin_dir / "sudo").write_text(
        f'#!/bin/sh\necho "$@" >> "{log}"\n[ "$1" = tee ] && cat > "{tmp_path}/written" || true\n',
        encoding="utf-8",
    )
    (bin_dir / "apparmor_parser").write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    for name in ("sudo", "apparmor_parser"):
        (bin_dir / name).chmod(0o755)
    return {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
        "RAGON_APPARMOR_DIR": str(profiles),
        "RAGON_USERNS_SYSCTL": str(sysctl),
        # No setuid helper unless a test names one (this machine's Google Chrome has one).
        "RAGON_SANDBOX_HELPERS": "",
    }


def test_an_unpacked_build_carries_its_own_profile_script():
    # The zip (and `out/Ragon-linux-<arch>/`) has no postinst; the script beside the binary
    # writes the profile for the folder it is in. It names the binary app.json names.
    forge = (ELECTRON / "forge.config.js").read_text(encoding="utf-8")
    assert 'path.join(__dirname, "linux", "install-sandbox-profile.sh")' in forge
    assert 'if (process.platform === "linux")' in forge
    script = SANDBOX_SCRIPT.read_text(encoding="utf-8")
    assert f'BINARY="$DIR/{app_config()["executable"]}"' in script
    assert os.access(SANDBOX_SCRIPT, os.X_OK)
    # Its own name: neither the .deb's (`ragon`) nor a checkout's (`ragon-desktop-dev`).
    assert "PROFILE_NAME=ragon-unpacked" in script
    assert 'profile $PROFILE_NAME "$BINARY" flags=(unconfined) {' in script and "userns," in script
    # No SUID helper and no --no-sandbox as a way out.
    assert "--no-sandbox" not in script and "chmod 4755" not in script
    # Without an administrator it names a Chromium browser's own root-owned helper, if one is there.
    assert (
        "/opt/google/chrome/chrome-sandbox" in script and "CHROME_DEVEL_SANDBOX=$HELPER" in script
    )
    assert '[ -u "$HELPER" ]' in script and 'stat -c %u "$HELPER"' in script


def test_the_script_and_ragon_app_look_for_the_same_helpers():
    # specs/DREAMFERENCE_RAGON_NO_SUDO.md §5.3: the script names the helper `ragon app` would use,
    # so both try the same browsers' helpers in the same order.
    app = (Path(__file__).resolve().parents[1] / "ragon-rs" / "src" / "app.rs").read_text(
        encoding="utf-8"
    )
    table = app.split("const SETUID_HELPERS", 1)[1].split("];", 1)[0]
    in_app = re.findall(r'\("[^"]+", "(/[^"]+)"\)', table)
    script = SANDBOX_SCRIPT.read_text(encoding="utf-8")
    in_script = script.split('DEFAULT_HELPERS="', 1)[1].split('"', 1)[0].split()
    assert len(in_app) == 9
    assert in_script == in_app


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="Linux install-sandbox-profile.sh AppArmor helper script is Linux-only",
)
def test_the_script_prints_the_commands_before_sudo_runs(tmp_path):
    import subprocess

    folder = _unpacked(tmp_path)
    env = _script_env(tmp_path, restricted=True)
    # A file that names the binary but grants no `userns,` does not count.
    (tmp_path / "apparmor.d" / "stale").write_text(
        f'profile stale "{folder.resolve()}/Ragon" {{\n}}\n', encoding="utf-8"
    )
    result = subprocess.run(
        [str(folder / "install-sandbox-profile.sh")],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr
    binary = str(folder.resolve() / "Ragon")
    assert "sudo tee /etc/apparmor.d/ragon-unpacked" in result.stdout
    assert "sudo apparmor_parser -r -T -W /etc/apparmor.d/ragon-unpacked" in result.stdout
    assert "Without an administrator" not in result.stdout
    assert (tmp_path / "root.log").read_text(encoding="utf-8").splitlines() == [
        "tee /etc/apparmor.d/ragon-unpacked",
        "apparmor_parser -r -T -W /etc/apparmor.d/ragon-unpacked",
    ]
    written = (tmp_path / "written").read_text(encoding="utf-8")
    assert (
        f'profile ragon-unpacked "{binary}" flags=(unconfined) {{' in written
        and "userns," in written
    )


def test_the_script_changes_nothing_when_nothing_is_needed(tmp_path):
    import subprocess

    folder = _unpacked(tmp_path)
    script = str(folder / "install-sandbox-profile.sh")
    # --print: the commands and the profile, and no sudo.
    env = _script_env(tmp_path, restricted=True)
    printed = subprocess.run(
        [script, "--print"], env=env, capture_output=True, text=True, timeout=30
    )
    assert printed.returncode == 0 and "profile ragon-unpacked" in printed.stdout
    # Already covered (the .deb's profile, say): a second attachment would conflict.
    (tmp_path / "apparmor.d" / "ragon").write_text(
        f'profile ragon "{folder.resolve()}/Ragon" flags=(unconfined) {{\n  userns,\n}}\n',
        encoding="utf-8",
    )
    covered = subprocess.run([script], env=env, capture_output=True, text=True, timeout=30)
    assert covered.returncode == 0 and "Nothing to do" in covered.stdout
    # A kernel that does not restrict user namespaces needs no profile.
    unrestricted = subprocess.run(
        [script],
        env=_script_env(tmp_path, restricted=False),
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert unrestricted.returncode == 0 and "does not restrict" in unrestricted.stdout
    assert not (tmp_path / "root.log").exists()
    # No binary beside it: refused.
    (folder / "Ragon").unlink()
    assert (
        subprocess.run([script], env=env, capture_output=True, text=True, timeout=30).returncode
        == 1
    )


def test_no_two_modules_differ_only_in_case():
    # Windows and macOS file systems ignore case, so `./SideChat` there resolves to sidechat.ts
    # before SideChat.tsx and the UI does not build (windows.yml).
    suffixes = (".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs")
    stems: dict[tuple[Path, str], set[str]] = {}
    for root in (Path(UI_DIR) / "src", ELECTRON / "src"):
        for path in root.rglob("*"):
            stem = path.name.split(".")[0]
            # A test file is never imported, so only modules can be mistaken for one another.
            if (
                path.suffix in suffixes
                and "node_modules" not in path.parts
                and ".test." not in path.name
            ):
                stems.setdefault((path.parent, stem.lower()), set()).add(stem)
    clashes = {str(folder / key): names for (folder, key), names in stems.items() if len(names) > 1}
    assert not clashes


def test_run_without_a_checkout_or_an_installed_app_fails_and_says_why(capsys):
    with (
        patch.object(DesktopRunner, "has_source", return_value=False),
        patch.object(DesktopRunner, "installed_app", return_value=None),
        patch("subprocess.call") as call,
    ):
        assert DesktopRunner.run() == 1
        call.assert_not_called()
    assert "release install does not have" in capsys.readouterr().out


def test_run_opens_nothing_when_a_step_before_the_window_fails(capsys):
    for failing in ({"copy_bundled_binaries": False}, {"_npm": False}, {"binary_path": None}):
        values = {
            "has_source": True,
            "_ensure_toolchain": True,
            "install_packages": True,
            "copy_bundled_binaries": True,
            "_npm": True,
            "binary_path": "/opt/Ragon",
        } | failing
        with contextlib.ExitStack() as stack:
            for name, value in values.items():
                stack.enter_context(patch.object(DesktopRunner, name, return_value=value))
            entry = stack.enter_context(patch.object(DesktopRunner, "install_desktop_entry"))
            call = stack.enter_context(patch("subprocess.call"))
            assert DesktopRunner.run() == 1, failing
            call.assert_not_called()
            entry.assert_not_called()
    assert "The package step wrote no app" in capsys.readouterr().out


def test_build_fails_without_a_checkout_or_when_forge_fails():
    with (
        patch.object(DesktopRunner, "has_source", return_value=False),
        patch.object(DesktopRunner, "_ensure_toolchain") as toolchain,
    ):
        assert DesktopRunner.build() == 1
        toolchain.assert_not_called()
    with (
        patch.object(DesktopRunner, "has_source", return_value=True),
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "copy_bundled_binaries", return_value=True),
        patch.object(DesktopRunner, "_npm", return_value=False),
        patch.object(DesktopRunner, "install_desktop_entry") as entry,
    ):
        assert DesktopRunner.build() == 1
        entry.assert_not_called()
    with (
        patch.object(DesktopRunner, "has_source", return_value=True),
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=False),
        patch.object(DesktopRunner, "install_packages") as packages,
    ):
        assert DesktopRunner.build() == 1
        packages.assert_not_called()


def test_install_fails_without_a_checkout_a_toolchain_or_the_profile_it_needs():
    with (
        patch.object(DesktopRunner, "has_source", return_value=False),
        patch.object(DesktopRunner, "_ensure_toolchain") as toolchain,
    ):
        assert DesktopRunner.install() == 1
        toolchain.assert_not_called()
    with (
        patch.object(DesktopRunner, "has_source", return_value=True),
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=False),
        patch.object(DesktopInstaller, "install_apparmor_profile") as profile,
    ):
        assert DesktopRunner.install() == 1
        profile.assert_not_called()
    with (
        patch.object(DesktopRunner, "has_source", return_value=True),
        patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
        patch.object(DesktopRunner, "install_packages", return_value=True),
        patch.object(DesktopRunner, "dev_binaries", return_value=["/opt/electron"]),
        patch.object(DesktopInstaller, "uncovered", return_value=["/opt/electron"]),
        patch.object(DesktopInstaller, "covering_profile", return_value=None),
        patch.object(DesktopInstaller, "install_apparmor_profile", return_value=False),
        patch.object(DesktopRunner, "install_desktop_entry") as entry,
    ):
        assert DesktopRunner.install() == 1
        entry.assert_not_called()


def test_install_registers_an_app_already_built_and_not_one_that_is_not():
    for built, registered in (("/opt/Ragon", True), (None, False)):
        with (
            patch.object(DesktopRunner, "has_source", return_value=True),
            patch.object(DesktopRunner, "_ensure_toolchain", return_value=True),
            patch.object(DesktopRunner, "install_packages", return_value=True),
            patch.object(DesktopRunner, "dev_binaries", return_value=["/opt/electron"]),
            patch.object(DesktopInstaller, "uncovered", return_value=[]),
            patch.object(DesktopRunner, "binary_path", return_value=built),
            patch.object(DesktopRunner, "install_desktop_entry") as entry,
        ):
            assert DesktopRunner.install() == 0
            assert entry.called is registered


def test_status_is_ready_only_with_ragon_built_the_toolchain_complete_and_the_sandbox_covered(
    tmp_path, capsys
):
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    ragon = tmp_path / "ragon"
    ragon.write_text("", encoding="utf-8")
    cases = [
        (str(ragon), True, True, True, 0),
        (str(tmp_path / "missing"), True, True, True, 1),
        (str(ragon), False, True, True, 1),
        (str(ragon), True, False, True, 1),
        (str(ragon), True, True, False, 0),  # a release install has no checkout binaries to cover
    ]
    for path, complete, covered, source, expected in cases:
        with (
            patch.object(CodexBrandedBuilder, "executable_path", return_value=path),
            patch.object(DesktopInstaller, "report", return_value=(complete, [])),
            patch.object(DesktopRunner, "has_source", return_value=source),
            patch.object(DesktopRunner, "installed_app", return_value="/bin/ragon-app"),
            patch.object(DesktopRunner, "app_version", return_value="Ragon 9.9.9"),
            patch.object(DesktopRunner, "dev_binaries", return_value=[]),
            patch.object(DesktopRunner, "warn_uncovered", return_value=covered),
        ):
            assert DesktopRunner.status() == expected, (path, complete, covered, source)
    assert "build it with: ragon-admin codex build" in capsys.readouterr().out


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="Linux packaged binary mode-bit executable check is POSIX-only",
)
def test_the_binary_is_an_executable_file_in_the_package_output_or_none(tmp_path):
    from dreamference.chat import desktop_runner

    electron = tmp_path / "electron"
    with (
        patch.object(desktop_runner, "ELECTRON_DIR", electron),
        patch.object(desktop_runner, "APP_CONFIG", electron / "app.json"),
    ):
        assert DesktopRunner.binary_path() is None  # nothing packaged yet
        (electron / "out" / "Ragon-linux-arm64").mkdir(parents=True)
        plain = electron / "out" / "Ragon-linux-arm64" / "Ragon"
        plain.write_text("", encoding="utf-8")
        assert DesktopRunner.binary_path() is None  # a file that cannot run is not the app
        runnable = electron / "out" / "Ragon-linux-x64" / "Ragon"
        runnable.parent.mkdir()
        runnable.write_text("", encoding="utf-8")
        runnable.chmod(0o755)
        assert DesktopRunner.binary_path() == str(runnable)


def test_a_broken_app_config_reads_as_empty_and_the_defaults_apply(tmp_path):
    from dreamference.chat import desktop_runner

    config = tmp_path / "app.json"
    config.write_text("{not json", encoding="utf-8")
    with patch.object(desktop_runner, "APP_CONFIG", config):
        assert DesktopRunner._app_config() == {}
    with patch.object(desktop_runner, "APP_CONFIG", tmp_path / "missing.json"):
        assert DesktopRunner._app_config() == {}


def test_registration_that_cannot_write_its_folders_or_entry_reports_false(tmp_path, capsys):
    from dreamference.chat import desktop_runner

    blocker = tmp_path / "blocker"
    blocker.write_text("", encoding="utf-8")
    with (
        patch.object(desktop_runner, "DESKTOP_ENTRY_DIR", str(blocker / "applications")),
        patch.object(desktop_runner, "ICON_DIR", str(tmp_path / "icons")),
        patch.object(DesktopRunner, "binary_path", return_value="/opt/Ragon"),
        patch("subprocess.run") as run,
    ):
        assert DesktopRunner.install_desktop_entry() is False
        run.assert_not_called()
    assert "Could not create the XDG directories" in capsys.readouterr().out

    entries = tmp_path / "applications"
    (entries / desktop_runner.DESKTOP_ENTRY_NAME).mkdir(parents=True)  # the entry's name is taken
    with (
        patch.object(desktop_runner, "DESKTOP_ENTRY_DIR", str(entries)),
        patch.object(desktop_runner, "ICON_DIR", str(tmp_path / "icons")),
        patch.object(DesktopRunner, "binary_path", return_value="/opt/Ragon"),
        patch("subprocess.run") as run,
    ):
        assert DesktopRunner.install_desktop_entry() is False
        run.assert_not_called()
    assert "Could not write the desktop entry" in capsys.readouterr().out


def test_desktop_runner_install_desktop_entry_survives_icon_copy_failure(tmp_path, capsys):
    # shutil.copyfile can raise OSError (e.g. read-only mount); the entry must
    # still be written even when the icon copy fails.
    from dreamference.chat import desktop_runner

    with (
        patch.object(desktop_runner, "DESKTOP_ENTRY_DIR", str(tmp_path / "applications")),
        patch.object(desktop_runner, "ICON_DIR", str(tmp_path / "icons")),
        patch.object(desktop_runner, "APP_ICON_SOURCE", tmp_path / "missing.png"),
        patch.object(DesktopRunner, "binary_path", return_value="/opt/Ragon"),
        patch("subprocess.run") as run,
    ):
        assert DesktopRunner.install_desktop_entry() is True
    assert "Could not install the app icon" in capsys.readouterr().out
    entry = tmp_path / "applications" / desktop_runner.DESKTOP_ENTRY_NAME
    assert entry.is_file()
    assert run.call_count == 1


def fake_app(folder: Path, answer: str = "Ragon 9.9.9", code: int = 0) -> Path:
    if os.name == "nt":
        app = folder / "app" / "Ragon.cmd"
        app.parent.mkdir(parents=True)
        echo_line = f"echo {answer}\r\n" if answer else ""
        app.write_text(f"@echo off\r\n{echo_line}exit /b {code}\r\n")
        return app
    app = folder / "app" / "Ragon"
    app.parent.mkdir(parents=True)
    app.write_text(f"#!/bin/sh\necho '{answer}'\nexit {code}\n", encoding="utf-8")
    app.chmod(0o755)
    return app


def test_the_installed_app_is_found_on_path_or_by_the_installers_record(tmp_path, monkeypatch):
    app = fake_app(tmp_path)
    install = tmp_path / "ragon"
    install.mkdir()
    monkeypatch.setenv("RAGON_INSTALL_DIR", str(install))
    with patch("shutil.which", return_value=None):
        assert DesktopRunner.installed_app() is None  # no record, nothing on PATH
        (install / "desktop-app").write_text(
            f"path={app.parent}\nversion=v9.9.9\n", encoding="utf-8"
        )
        assert DesktopRunner.installed_app() == str(app)
        if os.name == "nt":
            app.rename(app.with_suffix(".txt"))
        else:
            app.chmod(0o644)
        assert DesktopRunner.installed_app() is None  # a record naming something that cannot run
    with patch("shutil.which", return_value="/usr/bin/ragon-app"):
        assert DesktopRunner.installed_app() == "/usr/bin/ragon-app"


def test_run_on_a_release_install_opens_the_installed_app_and_builds_nothing(tmp_path):
    with (
        patch.object(DesktopRunner, "has_source", return_value=False),
        patch.object(DesktopRunner, "installed_app", return_value="/home/u/.local/bin/ragon-app"),
        patch.object(DesktopRunner, "_ensure_toolchain") as toolchain,
        patch.object(DesktopRunner, "_npm") as npm,
        patch("subprocess.call", return_value=0) as call,
    ):
        assert DesktopRunner.run() == 0
    assert call.call_args.args[0] == ["/home/u/.local/bin/ragon-app"]
    toolchain.assert_not_called()
    npm.assert_not_called()


def test_status_on_a_release_install_reports_the_installed_app_as_it_is(tmp_path, capsys):
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    ragon = tmp_path / "ragon"
    ragon.write_text("", encoding="utf-8")
    working = fake_app(tmp_path / "ok", "Ragon 9.9.9")
    broken = fake_app(tmp_path / "bad", "", code=1)
    cases = [
        (None, 1, "none found"),
        (str(broken), 1, "does not answer"),
        (str(working), 0, "Ragon 9.9.9"),
    ]
    for app, expected, said in cases:
        with (
            patch.object(CodexBrandedBuilder, "executable_path", return_value=str(ragon)),
            patch.object(DesktopRunner, "has_source", return_value=False),
            patch.object(DesktopRunner, "installed_app", return_value=app),
            patch.object(DesktopInstaller, "report") as report,
        ):
            assert DesktopRunner.status() == expected, app
            report.assert_not_called()  # the toolchain is not what a release install uses
        assert said in capsys.readouterr().out


def test_windows_gets_a_version_of_at_most_four_numbers():
    # The packager parses Windows' version resource as "a.b.c.d": a candidate of a patch release
    # (`0.9.9.2-rc.1`, five dot-separated parts) stopped the Windows app build. Run the function
    # forge.config.js hands the packager its version with.
    import shutil
    import subprocess

    import pytest

    node = shutil.which("node")
    node = os.path.realpath(node) if node else None  # a link under ~/.local/bin is refused
    if node is None:
        pytest.skip("no node")
    forge = (ELECTRON / "forge.config.js").read_text(encoding="utf-8")
    function = re.search(r"function packagerVersion\(.*?\n}\n", forge, re.S)
    assert function and "appVersion = packagerVersion(" in forge
    cases = [
        ("0.9.9.2-rc.1", "win32", "0.9.9.2"),
        ("0.9.9.2", "win32", "0.9.9.2"),
        ("0.9.9-rc.1", "win32", "0.9.9-rc.1"),
        ("0.9.9.2-rc.1", "darwin", "0.9.9.2-rc.1"),
        ("0.9.9.2-rc.1", "linux", "0.9.9.2-rc.1"),
    ]
    script = function.group(0) + "".join(
        f"console.log(packagerVersion({json.dumps(v)}, {json.dumps(p)}));\n" for v, p, _ in cases
    )
    out = subprocess.run([node, "-e", script], capture_output=True, text=True, check=True).stdout
    assert out.split() == [want for _, _, want in cases]


def _run_postinst(tmp_path, apparmor_dir_exists):
    """Run the .deb postinst with every system path rewritten into tmp_path."""
    import subprocess

    text = (ELECTRON / "linux" / "postinst").read_text(encoding="utf-8")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    profile_dir = tmp_path / "etc" / "apparmor.d"
    if apparmor_dir_exists:
        profile_dir.mkdir(parents=True)
    for old in (
        "PROFILE=/etc/apparmor.d/ragon",
        "/usr/bin/ragon-app",
        "/sys/kernel/security/apparmor",
        "/usr/share/applications",
    ):
        assert old in text
    text = text.replace("PROFILE=/etc/apparmor.d/ragon", f"PROFILE={profile_dir}/ragon")
    text = text.replace("/usr/bin/ragon-app", f"{bin_dir}/ragon-app")
    text = text.replace("/sys/kernel/security/apparmor", str(tmp_path / "sys-apparmor"))
    text = text.replace("/usr/share/applications", str(tmp_path / "applications"))
    script = tmp_path / "postinst"
    script.write_text(text, encoding="utf-8")
    done = subprocess.run(["sh", str(script)], capture_output=True, text=True)
    return done, bin_dir, profile_dir


@pytest.mark.skipif(sys.platform == "win32", reason="a Debian postinst")
def test_deb_postinst_configures_without_an_apparmor_directory(tmp_path):
    """#1682: without /etc/apparmor.d the postinst skips the profile, still writes ragon-app, exits 0."""
    done, bin_dir, profile_dir = _run_postinst(tmp_path, apparmor_dir_exists=False)
    assert done.returncode == 0, done.stderr
    assert (bin_dir / "ragon-app").exists()
    assert not profile_dir.exists()


@pytest.mark.skipif(sys.platform == "win32", reason="a Debian postinst")
def test_deb_postinst_writes_the_apparmor_profile_when_the_directory_exists(tmp_path):
    """#1682: with /etc/apparmor.d present the postinst still writes the profile and ragon-app."""
    done, bin_dir, profile_dir = _run_postinst(tmp_path, apparmor_dir_exists=True)
    assert done.returncode == 0, done.stderr
    assert (bin_dir / "ragon-app").exists()
    assert "userns," in (profile_dir / "ragon").read_text(encoding="utf-8")
