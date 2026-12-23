"""Toolchain Verification for the Ragon Desktop App.

This module provides the DesktopInstaller class, which reports whether this machine can build the
Electron app in `desktop/electron` (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md) and installs
the parts it is allowed to install.

The app is Electron, so its build needs Node and npm and nothing else: Electron itself comes from
npm as a prebuilt binary, and Work's UI and the main process are built with Vite. There are no
system headers to install, because the engine is bundled rather than linked from the platform.

One thing the *running* app needs that a build cannot give it: on Ubuntu 24.04 Chromium's sandbox
creates a user namespace, which the kernel refuses to programs without an AppArmor profile
(`kernel.apparmor_restrict_unprivileged_userns=1`). The `.deb` writes that profile in its
`postinst`; for a checkout's build and dev run, `install_apparmor_profile()` writes one covering
the binaries here, with sudo, and the escalation is deliberately *visible*: the command is
printed before it runs and sudo prompts on the terminal. An unpacked build (the zip) carries its
own `install-sandbox-profile.sh` beside the binary (desktop/electron/linux/), since nothing of
ours installs it. `covering_profile()` tells whether a binary already has a profile, whichever of
the three wrote it.

The Rust helpers (`has_rust`, `cargo_path`, `install_rust`) stay here because the Codex build
(`CodexBrandedBuilder`, `CodexTestRunner`) drives rustup through them; the desktop app no longer
needs Rust.
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path, PurePosixPath
from typing import Final

# Where rustup puts the toolchain, and the installer that puts it there (used by the Codex build).
CARGO_BIN: Final[str] = str(Path("~/.cargo/bin").expanduser())
RUSTUP_URL: Final[str] = "https://sh.rustup.rs"

# The oldest Node the build accepts: Electron Forge 8 declares `node >= 22.13.0` (its packages are
# ESM); the release workflows build with the newest 22.
MIN_NODE_VERSION: Final[tuple[int, int]] = (22, 13)

# Where a checkout's AppArmor profile goes, and its name.
APPARMOR_PROFILE_PATH: Final[str] = "/etc/apparmor.d/ragon-desktop-dev"
APPARMOR_PROFILE_NAME: Final[str] = "ragon-desktop-dev"

# Where every AppArmor profile is read from, and the switch under which a program without one is
# refused a user namespace (Ubuntu 24.04 and later set it to 1).
APPARMOR_DIR: Final[str] = "/etc/apparmor.d"
USERNS_RESTRICTED: Final[str] = "1"
USERNS_RULE: Final[str] = "userns,"
MISSING_NODE: Final[str] = "node"
MISSING_NPM: Final[str] = "npm"
MISSING_DPKG: Final[str] = "dpkg"
USERNS_SYSCTL: Final[str] = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns"


def _say(text: str) -> None:
    """Writes one line about the desktop toolchain for the person running the install, shown at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


class DesktopInstaller:
    """Verifies and provisions what the Ragon desktop app is built and run with."""

    @classmethod
    def missing_prerequisites(cls, build: bool = False) -> list[str]:
        """Lists the prerequisites that are absent, in the order they should be installed.

        Args:
            build (bool): Whether the `.deb` is to be made, which Forge's maker does with `dpkg`
                and `dpkg-deb` (no `fakeroot`: since Forge 8 it runs `dpkg-deb --root-owner-group`
                itself); a dev run needs neither.

        Returns:
            List[str]: Short identifiers -- `"node"`, `"npm"`, `"dpkg"` -- for whatever is
                missing. An empty list means the app can be built.
        """
        missing: list[str] = []
        version = cls.node_version()
        if version is None or version < MIN_NODE_VERSION:
            missing.append("node")
        if shutil.which("npm") is None:
            missing.append("npm")
        if build and (shutil.which("dpkg") is None or shutil.which("dpkg-deb") is None):
            missing.append("dpkg")
        return missing

    @classmethod
    def node_version(cls) -> tuple[int, int] | None:
        """The major and minor version of the `node` on PATH.

        Returns:
            Optional[Tuple[int, int]]: The version, or None when there is no node or its answer
                cannot be read.
        """
        node = shutil.which("node")
        if node is None:
            return None
        try:
            result = subprocess.run(
                [node, "--version"], capture_output=True, text=True, timeout=30, check=False
            )
        except (OSError, subprocess.SubprocessError):
            return None
        parts = result.stdout.strip().lstrip("v").split(".")
        try:
            return int(parts[0]), int(parts[1]) if len(parts) > 1 else 0
        except ValueError:
            return None

    # -- Rust, for the Codex build -----------------------------------------------------------------

    @classmethod
    def has_rust(cls) -> bool:
        """Reports whether a Rust toolchain is on PATH or in the standard rustup location.

        Returns:
            bool: True if `cargo` can be found.
        """
        return cls.cargo_path() is not None

    @classmethod
    def cargo_path(cls) -> str | None:
        """Locates the `cargo` binary.

        Checks `~/.cargo/bin` as well as PATH, because a rustup installed in this same session is
        on disk but not yet on the PATH of the shell that installed it.

        Returns:
            Optional[str]: Absolute path to cargo, or None.
        """
        candidate = str(Path(CARGO_BIN) / "cargo")
        if Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
        return shutil.which("cargo")

    @classmethod
    def install_rust(cls) -> bool:
        """Installs a Rust toolchain with rustup, unattended.

        Returns:
            bool: True if cargo is present afterwards.
        """
        if cls.has_rust():
            return True
        if not shutil.which("curl"):
            _say("❌ curl is needed to fetch rustup.")
            return False

        _say("📦 Installing the Rust toolchain with rustup (this downloads a few hundred MB)...")
        try:
            result = subprocess.run(
                f"curl --proto '=https' --tlsv1.2 -sSf {RUSTUP_URL} | sh -s -- -y --no-modify-path",
                shell=True,
                timeout=1800,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            _say(f"❌ rustup failed: {exc}")
            return False
        if result.returncode != 0:
            _say("❌ rustup exited non-zero.")
            return False
        return cls.has_rust()

    # -- the sandbox's user namespace ----------------------------------------------------------------

    @classmethod
    def userns_allowed(cls) -> bool:
        """Report whether a program started from this shell may create a user namespace.

        That is what Chromium's sandbox does first. Under a terminal with a permissive AppArmor profile
        (PyCharm's) it may; from a plain terminal or the launcher it may not, until a profile
        names the binary.

        Returns:
            bool: True if `unshare -U true` succeeds.
        """
        if shutil.which("unshare") is None:
            return True
        try:
            # `aa-exec -p unconfined` asks as an unconfined program would, which is how the
            # launcher starts the app; without aa-exec, this shell's own confinement answers.
            command = (
                ["aa-exec", "-p", "unconfined", "--", "unshare", "-U", "true"]
                if shutil.which("aa-exec")
                else ["unshare", "-U", "true"]
            )
            return (
                subprocess.run(command, capture_output=True, timeout=10, check=False).returncode
                == 0
            )
        except (OSError, subprocess.SubprocessError):
            return True

    @classmethod
    def userns_restricted(cls) -> bool:
        """Whether this kernel refuses a user namespace to programs without an AppArmor profile.

        Returns:
            bool: True if `kernel.apparmor_restrict_unprivileged_userns` is 1.
        """
        try:
            with Path(USERNS_SYSCTL).open() as handle:
                return handle.read().strip() == USERNS_RESTRICTED
        except OSError:
            return False

    @classmethod
    def covering_profile(cls, binary: str) -> str | None:
        """Finds a profile file that attaches to the binary.

        the `.deb`'s (`ragon`), a checkout's (`ragon-desktop-dev`) or an unpacked build's
        (`ragon-unpacked`). A profile attaches by the quoted absolute path, which is how all
        three name it; the files are world-readable, so no root is needed to look.

        Args:
            binary (str): The Electron binary's absolute path.

        Returns:
            Optional[str]: The profile file naming it, or None.
        """
        needle = f'"{binary}"'
        try:
            names = sorted(entry.name for entry in Path(APPARMOR_DIR).iterdir())
        except OSError:
            return None
        for name in names:
            path = str(Path(APPARMOR_DIR) / name)
            if not Path(path).is_file():
                continue
            try:
                with Path(path).open(encoding="utf-8", errors="replace") as handle:
                    text = handle.read()
            except OSError:
                continue
            if needle in text and USERNS_RULE in text:
                return path
        return None

    @classmethod
    def uncovered(cls, binaries: list[str]) -> list[str]:
        """List the binaries that would be refused their sandbox from the launcher or a terminal.

        That is none where the kernel does not restrict user namespaces, else those no
        profile names.

        Args:
            binaries (List[str]): Absolute paths, whether or not they exist yet.

        Returns:
            List[str]: The binaries that need a profile.
        """
        if not cls.userns_restricted():
            return []
        return [binary for binary in binaries if cls.covering_profile(binary) is None]

    @classmethod
    def apparmor_profile(cls, binaries: list[str]) -> str:
        """The AppArmor profile text that grants `userns` to the given binaries.

        the shape of the `.deb`'s profile (desktop/electron/linux/postinst) and of Ubuntu's own
        sandbox profiles.

        Args:
            binaries (List[str]): Absolute paths of the Electron binaries a checkout runs.

        Returns:
            str: The profile.
        """
        lines = [
            "# Written by `ragon-admin desktop install` (Ragon by Dreamference). It lets the desktop",
            "# app's Chromium create the user namespace its sandbox needs, which Ubuntu otherwise refuses",
            "# to programs without a profile (kernel.apparmor_restrict_unprivileged_userns=1).",
            "abi <abi/4.0>,",
            "include <tunables/global>",
            "",
        ]
        for index, binary in enumerate(binaries):
            name = APPARMOR_PROFILE_NAME if index == 0 else f"{APPARMOR_PROFILE_NAME}-{index}"
            lines += [f'profile {name} "{binary}" flags=(unconfined) {{', "  userns,", "}", ""]
        return "\n".join(lines)

    @classmethod
    def install_apparmor_profile(cls, binaries: list[str]) -> bool:
        """Writes and loads the profile with sudo, printing the command first.

        A binary need not exist yet: a profile attaches by path when the program is started, so
        the packaged app's path is covered before the first `desktop run` writes it.

        Args:
            binaries (List[str]): The absolute paths to cover.

        Returns:
            bool: True once the profile is loaded, or when nothing needed doing.
        """
        binaries = [
            binary
            for binary in binaries
            if Path(binary).is_absolute() or PurePosixPath(binary).is_absolute()
        ]
        if not binaries:
            return cls.userns_allowed()
        if not shutil.which("sudo") or not shutil.which("apparmor_parser"):
            _say(
                "⚠️  Chromium's sandbox needs a user namespace, and this machine refuses one without an"
            )
            _say("   AppArmor profile; sudo or apparmor_parser is missing, so write it yourself:")
            _say(cls.apparmor_profile(binaries))
            return False
        _say(
            "📦 Installing the AppArmor profile the desktop app's sandbox needs (sudo will ask for your password):"
        )
        _say(
            f"   sudo tee {APPARMOR_PROFILE_PATH} && sudo apparmor_parser -r -T -W {APPARMOR_PROFILE_PATH}"
        )
        try:
            written = subprocess.run(
                ["sudo", "tee", APPARMOR_PROFILE_PATH],
                input=cls.apparmor_profile(binaries),
                text=True,
                capture_output=True,
                timeout=300,
                check=False,
            )
            if written.returncode != 0:
                _say("❌ The profile was not written.")
                return False
            loaded = subprocess.run(
                ["sudo", "apparmor_parser", "-r", "-T", "-W", APPARMOR_PROFILE_PATH],
                timeout=300,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            _say(f"❌ Could not install the profile: {exc}")
            return False
        return loaded.returncode == 0

    @classmethod
    def report(cls, build: bool = False) -> tuple[bool, list[str]]:
        """Prints what is missing and how to get it.

        Args:
            build (bool): Whether the `.deb` is to be made (see `missing_prerequisites`).

        Returns:
            Tuple[bool, List[str]]: Whether the toolchain is complete, and what is missing.
        """
        missing = cls.missing_prerequisites(build)
        if not missing:
            _say(
                "✅ The desktop build toolchain is complete (Node and npm"
                + (" and dpkg)." if build else ").")
            )
            return True, missing

        _say("⚠️  The Ragon desktop toolchain is incomplete:")
        if MISSING_NODE in missing:
            _say(
                f"   • Node.js {MIN_NODE_VERSION[0]}.{MIN_NODE_VERSION[1]} or later is needed "
                "(Electron, Vite and Forge run on it)."
            )
        if MISSING_NPM in missing:
            _say("   • npm is needed to install the app's packages.")
        if MISSING_DPKG in missing:
            _say(
                "   • dpkg and dpkg-deb are needed to make the .deb (a Debian or Ubuntu system has both)."
            )
        if MISSING_NODE in missing or MISSING_NPM in missing:
            _say(
                "💡 Install Node.js from your distribution or nodejs.org, then `ragon-admin desktop install`."
            )
        return False, missing
