"""Provisioning and Linux AppArmor sandbox helpers for Ragon's clean browser.

`ragon-admin browser install` downloads (or unpacks `--from <archive>`) a pinned Chrome for
Testing build into `$CODEX_HOME/browser/bin`, checks its SHA-256 before extracting a single
entry, and writes a stamp file. On Unix it also creates a relative `chromium` link so
`ragon-browser` launches the verified binary with its sibling libraries intact. Windows x64
provisioning is opt-in via `RAGON_MANAGED_BROWSER_WINDOWS=1` and uses the installed executable
directly (`specs/DREAMFERENCE_RAGON_BROWSER_USE.md`
§§5.3, 5.4, 12.4 row BU31; `BU2` probe findings).

On Ubuntu 24.04 and later (`kernel.apparmor_restrict_unprivileged_userns=1`), an unpacked
Chromium without a root-owned setuid helper needs an AppArmor profile granting `userns` to build
its sandbox; Ragon never starts a browser without its sandbox. `HostSafetySetup` calls
`CleanBrowserInstaller.linux_apparmor_step()` during `ragon-admin host check|setup` to stage and
load `/etc/apparmor.d/ragon-browser` for the verified user-local binary only.
"""

import contextlib
import hashlib
import json
import os
import platform
import re
import shutil
import stat
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath
from typing import Final

from dreamference.config.airgapped_resolver import AIRGAPPED_OFF, AirgappedResolver

CHROME_FOR_TESTING_VERSION: Final[str] = "158.0.8127.107"
CHROME_FOR_TESTING_BASE_URL: Final[str] = "https://storage.googleapis.com/chrome-for-testing-public"
DOWNLOAD_TIMEOUT_SECONDS: Final[int] = 300
STREAM_CHUNK_BYTES: Final[int] = 1024 * 1024
MAX_ARCHIVE_BYTES: Final[int] = 2 * 1024 * 1024 * 1024
MAX_UNCOMPRESSED_BYTES: Final[int] = 2 * 1024 * 1024 * 1024
MAX_SYMLINK_TARGET_BYTES: Final[int] = 4096

SYSTEM_LINUX: Final[str] = "linux"
SYSTEM_DARWIN: Final[str] = "darwin"
SYSTEM_WINDOWS: Final[str] = "win32"
WINDOWS_MANAGED_BROWSER_ENV: Final[str] = "RAGON_MANAGED_BROWSER_WINDOWS"
WINDOWS_MANAGED_BROWSER_ON: Final[str] = "1"
WINDOWS_PIN_KEY: Final[str] = "win64"
WINDOWS_OS_NAME: Final[str] = "nt"
WIN_VERBATIM_PREFIX: Final[str] = "\\\\?\\"
MAX_SYMLINK_HOPS: Final[int] = 40
MAX_ARCHIVE_LINK_HOPS: Final[int] = 8
ARCH_AARCH64: Final[str] = "aarch64"
ARCH_ARM64: Final[str] = "arm64"
ARCH_X86_64: Final[str] = "x86_64"
ARCH_AMD64: Final[str] = "amd64"

PINS: Final[dict[tuple[str, str], dict[str, str]]] = {
    (SYSTEM_LINUX, ARCH_AARCH64): {
        "version": CHROME_FOR_TESTING_VERSION,
        "platform_key": "linux-arm64",
        "archive_name": "chrome-linux-arm64.zip",
        "url": (
            f"{CHROME_FOR_TESTING_BASE_URL}/{CHROME_FOR_TESTING_VERSION}"
            "/linux-arm64/chrome-linux-arm64.zip"
        ),
        "sha256": "18368baabebfa6cef247752a0c2778f431ed03c3940f64befea8b8fe2cee6d10",
        "top_dir": "chrome-linux-arm64",
        "relative_executable": "chrome-linux-arm64/chrome",
    },
    (SYSTEM_LINUX, ARCH_X86_64): {
        "version": CHROME_FOR_TESTING_VERSION,
        "platform_key": "linux64",
        "archive_name": "chrome-linux64.zip",
        "url": (
            f"{CHROME_FOR_TESTING_BASE_URL}/{CHROME_FOR_TESTING_VERSION}/linux64/chrome-linux64.zip"
        ),
        "sha256": "6cd5523dce2a8fe69e1578f36602afcee2ddda3d89ca8030abe25d60929353f7",
        "top_dir": "chrome-linux64",
        "relative_executable": "chrome-linux64/chrome",
    },
    (SYSTEM_DARWIN, ARCH_ARM64): {
        "version": CHROME_FOR_TESTING_VERSION,
        "platform_key": "mac-arm64",
        "archive_name": "chrome-mac-arm64.zip",
        "url": (
            f"{CHROME_FOR_TESTING_BASE_URL}/{CHROME_FOR_TESTING_VERSION}"
            "/mac-arm64/chrome-mac-arm64.zip"
        ),
        "sha256": "e4d6b2ed13ff288fc7500bb6e7398a20c173e74457f8514c0fb930811952f300",
        "top_dir": "chrome-mac-arm64",
        "relative_executable": (
            "chrome-mac-arm64/Google Chrome for Testing.app"
            "/Contents/MacOS/Google Chrome for Testing"
        ),
    },
    (SYSTEM_WINDOWS, ARCH_X86_64): {
        "version": CHROME_FOR_TESTING_VERSION,
        "platform_key": WINDOWS_PIN_KEY,
        "archive_name": "chrome-win64.zip",
        "url": (
            f"{CHROME_FOR_TESTING_BASE_URL}/{CHROME_FOR_TESTING_VERSION}/win64/chrome-win64.zip"
        ),
        "sha256": "d0a7815ae8a34213d3ebf1a212f012b19465d85d2d1518158e3fe27126214337",
        "top_dir": "chrome-win64",
        "relative_executable": "chrome-win64/chrome.exe",
    },
}

# The pin above needs macOS 13. By the macOS major before that: the last build Chrome released to
# Macs (extended stable channel) that it can run, and the SHA-256 of its `mac-arm64` archive. The
# publisher's list of versions ends earlier; its bucket also holds later builds (150.0.7871.251,
# 138.0.7204.260) that were never released to Macs. These get no security fixes any more.
OLDER_MACOS_BUILDS: Final[dict[str, tuple[str, str]]] = {
    "12": ("150.0.7871.250", "140b3d03e46ada122261e7c5777f8accb1701eada9d7f74e6d2ba4c754501b3c"),
    "11": ("138.0.7204.251", "d9d49d242d8dfee85891f7304d0c07c157a210462de0c33bb7267f4cc227fd87"),
}

LINUX_SYSTEM_CANDIDATES: Final[tuple[str, ...]] = (
    "/opt/google/chrome/chrome",
    "/snap/chromium/current/usr/lib/chromium-browser/chrome",
    "/usr/lib/chromium/chromium",
    "/usr/lib/chromium-browser/chromium-browser",
)
MACOS_SYSTEM_CANDIDATES: Final[tuple[str, ...]] = (
    "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
)

CODEX_HOME_ENV: Final[str] = "CODEX_HOME"
DEFAULT_CODEX_DIR: Final[str] = ".ragon"
BROWSER_SUBDIR: Final[str] = "browser"
BIN_SUBDIR: Final[str] = "bin"
CHROMIUM_LINK_NAME: Final[str] = "chromium"
STAMP_FILE_NAME: Final[str] = ".clean-browser.json"

PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_FILE_MODE: Final[int] = 0o600
EXEC_FILE_MODE: Final[int] = 0o755
REGULAR_FILE_MODE: Final[int] = 0o644
GROUP_OTHER_WRITE_MASK: Final[int] = 0o022
EXEC_ANY_MASK: Final[int] = 0o111
ZIP_ATTR_SHIFT: Final[int] = 16
ROOT_UID: Final[int] = 0

APPARMOR_DIR: Final[str] = "/etc/apparmor.d"
BROWSER_PROFILE_NAME: Final[str] = "ragon-browser"
BROWSER_PROFILE_PATH: Final[str] = f"{APPARMOR_DIR}/{BROWSER_PROFILE_NAME}"
USERNS_SYSCTL: Final[str] = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns"
SYSCTL_RESTRICTED: Final[str] = "1"
USERNS_RULE: Final[str] = "userns,"
MACOS_NO_SANDBOX_NOTE: Final[str] = (
    "On macOS the browser runs without the sandbox confinement other platforms add."
)
BROWSER_SANDBOX_STEP_NAME: Final[str] = "let the clean browser create its sandbox"
SAFE_APPARMOR_PATH: Final[re.Pattern[str]] = re.compile(r"^/[A-Za-z0-9._/+ -]+$")
OPEN_BRACE: Final[str] = "{"
NUL_CHAR: Final[str] = "\x00"
BACKSLASH_CHAR: Final[str] = "\\"
CUR_DIR_PART: Final[str] = "."
PARENT_DIR_PART: Final[str] = ".."


class CleanBrowserInstaller:
    """Provisions the pinned clean Chromium build and its Linux AppArmor `userns` profile."""

    @classmethod
    def codex_home(cls, codex_home: Path | None = None) -> Path:
        """Resolve `$CODEX_HOME` using the same precedence as `ragon-rs/airgapped`.

        Args:
            codex_home: Optional explicit override path.

        Returns:
            Path: Resolved `CODEX_HOME` path (`~/.ragon` by default).
        """
        if codex_home is not None:
            return codex_home
        configured = os.environ.get(CODEX_HOME_ENV, "")
        if configured:
            return Path(configured).expanduser()
        _, home = cls._target_account()
        return home / DEFAULT_CODEX_DIR

    @classmethod
    def pin_for(
        cls,
        system: str | None = None,
        machine: str | None = None,
    ) -> dict[str, str] | None:
        """Return the pinned Chrome for Testing metadata for `(system, machine)`.

        Args:
            system: Platform name (`linux`, `darwin`, `win32`); `sys.platform` when omitted.
            machine: CPU architecture (`aarch64`, `x86_64`, `arm64`); `platform.machine()` when
                omitted.

        Returns:
            dict[str, str] | None: Copy of the pin dictionary, or None if unsupported.
        """
        norm_system = cls._normalize_system(system or sys.platform)
        norm_machine = cls._normalize_machine(norm_system, machine or platform.machine())
        if (
            norm_system == SYSTEM_WINDOWS
            and os.environ.get(WINDOWS_MANAGED_BROWSER_ENV) != WINDOWS_MANAGED_BROWSER_ON
        ):
            return None
        pin = PINS.get((norm_system, norm_machine))
        if pin is None:
            return None
        if norm_system == SYSTEM_DARWIN:
            # Empty off a Mac, and `10.16` where the release is hidden: both keep the newest pin.
            older = OLDER_MACOS_BUILDS.get(platform.mac_ver()[0].split(".")[0])
            if older is not None:
                version, sha256 = older
                url = pin["url"].replace(pin["version"], version)
                return {**pin, "version": version, "url": url, "sha256": sha256}
        return dict(pin)

    @classmethod
    def bin_dir(cls, codex_home: Path | None = None) -> Path:
        """Return `$CODEX_HOME/browser/bin`.

        Args:
            codex_home: Optional `CODEX_HOME` override.

        Returns:
            Path: Directory holding the unpacked clean browser and its stamp.
        """
        return cls.codex_home(codex_home) / BROWSER_SUBDIR / BIN_SUBDIR

    @classmethod
    def link_path(cls, codex_home: Path | None = None) -> Path:
        """Return `$CODEX_HOME/browser/bin/chromium`.

        Args:
            codex_home: Optional `CODEX_HOME` override.

        Returns:
            Path: Stable symlink pointing at the unpacked clean browser executable.
        """
        return cls.bin_dir(codex_home) / CHROMIUM_LINK_NAME

    @classmethod
    def stamp_path(cls, codex_home: Path | None = None) -> Path:
        """Return `$CODEX_HOME/browser/bin/.clean-browser.json`.

        Args:
            codex_home: Optional `CODEX_HOME` override.

        Returns:
            Path: Stamp file recording the verified archive SHA-256 and version.
        """
        return cls.bin_dir(codex_home) / STAMP_FILE_NAME

    @classmethod
    def executable_path(
        cls,
        codex_home: Path | None = None,
        system: str | None = None,
        machine: str | None = None,
    ) -> Path | None:
        """Return the canonical unpacked clean-browser executable path for `(system, machine)`.

        Args:
            codex_home: Optional `CODEX_HOME` override.
            system: Optional OS override.
            machine: Optional CPU architecture override.

        Returns:
            Path | None: Expected executable path inside `$CODEX_HOME/browser/bin`, or None when
            the platform has no clean-browser pin.
        """
        pin = cls.pin_for(system=system, machine=machine)
        if pin is None:
            return None
        return cls.bin_dir(codex_home) / pin["relative_executable"]

    @classmethod
    def system_candidates(cls, system: str | None = None) -> list[Path]:
        """List installed system Chromium-family executables suitable as a clean browser (`BU2`).

        Args:
            system: Optional OS override (`linux` or `darwin`).

        Returns:
            list[Path]: Existing executable paths in priority order (never snap's confined
            `/snap/bin/chromium` wrapper, which overrides `--user-data-dir` and `MemoryMax`).
        """
        norm_system = cls._normalize_system(system or sys.platform)
        candidates = (
            LINUX_SYSTEM_CANDIDATES
            if norm_system == SYSTEM_LINUX
            else MACOS_SYSTEM_CANDIDATES
            if norm_system == SYSTEM_DARWIN
            else ()
        )
        return [Path(raw) for raw in candidates if Path(raw).is_file() and os.access(raw, os.X_OK)]

    @classmethod
    def sha256_file(cls, path: Path) -> str:
        """Compute the hexadecimal SHA-256 digest of `path` in bounded memory chunks.

        Args:
            path: File to hash.

        Returns:
            str: Lowercase 64-character SHA-256 hex digest.
        """
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            while chunk := handle.read(STREAM_CHUNK_BYTES):
                digest.update(chunk)
        return digest.hexdigest()

    @classmethod
    def is_installed(
        cls,
        codex_home: Path | None = None,
        system: str | None = None,
        machine: str | None = None,
    ) -> bool:
        """Check whether the pinned clean browser is installed and matches its stamp.

        Args:
            codex_home: Optional `CODEX_HOME` override.
            system: Optional OS override.
            machine: Optional CPU architecture override.

        Returns:
            bool: True when the binary and stamp both exist with safe permissions and match the
            pinned version and SHA-256.
        """
        pin = cls.pin_for(system=system, machine=machine)
        if pin is None:
            return False
        home = cls.codex_home(codex_home)
        exe = home / BROWSER_SUBDIR / BIN_SUBDIR / pin["relative_executable"]
        stamp = cls.stamp_path(home)
        if not cls._is_regular_non_symlink(exe) or not os.access(exe, os.X_OK):
            return False
        if not cls._is_regular_non_symlink(stamp):
            return False
        try:
            recorded = json.loads(stamp.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        if not isinstance(recorded, dict):
            return False
        return (
            recorded.get("version") == pin["version"]
            and recorded.get("platform_key") == pin["platform_key"]
            and recorded.get("sha256") == pin["sha256"]
        )

    @classmethod
    def install(
        cls,
        *,
        archive: str | Path | None = None,
        force: bool = False,
        codex_home: Path | None = None,
        system: str | None = None,
        machine: str | None = None,
    ) -> bool:
        """Provision the pinned Chrome for Testing build into `$CODEX_HOME/browser/bin`.

        Args:
            archive: Local `.zip` archive path (`--from`) for offline / air-gapped installs.
            force: Reinstall even when the pinned version is already present.
            codex_home: Optional `CODEX_HOME` override.
            system: Optional OS override.
            machine: Optional CPU architecture override.

        Returns:
            bool: True if the pinned clean browser is installed and verified afterwards.
        """
        norm_system = cls._normalize_system(system or sys.platform)
        norm_machine = cls._normalize_machine(norm_system, machine or platform.machine())
        pin = cls.pin_for(system=norm_system, machine=norm_machine)
        if pin is None:
            cls._say(
                f"❌ Clean browser install is supported on Linux (aarch64, x86_64) and "
                f"macOS (arm64); got {system or sys.platform} / {machine or platform.machine()}.",
                err=True,
            )
            return False

        home = cls.codex_home(codex_home)
        if archive is None and not force and cls.is_installed(home, norm_system, norm_machine):
            exe = home / BROWSER_SUBDIR / BIN_SUBDIR / pin["relative_executable"]
            cls._say(f"✅ Clean browser {pin['version']} is already installed: {exe}")
            cls._print_linux_sandbox_hint(exe, norm_system)
            return True

        bin_root = cls._prepare_bin_dir(home)
        if bin_root is None:
            return False

        if archive is not None:
            ok = cls._install_from_local_archive(Path(archive), bin_root, pin)
        else:
            ok = cls._download_and_install(bin_root, pin)
        if not ok:
            return False

        exe = bin_root / pin["relative_executable"]
        cls._say(f"✅ Installed clean browser {pin['version']} ({pin['platform_key']}): {exe}")
        cls._print_linux_sandbox_hint(exe, norm_system)
        return True

    @classmethod
    def status(
        cls,
        *,
        codex_home: Path | None = None,
        system: str | None = None,
        machine: str | None = None,
    ) -> int:
        """Print clean-browser installation, system browser candidates, and sandbox status.

        Args:
            codex_home: Optional `CODEX_HOME` override.
            system: Optional OS override.
            machine: Optional CPU architecture override.

        Returns:
            int: Exit status (`0`).
        """
        norm_system = cls._normalize_system(system or sys.platform)
        norm_machine = cls._normalize_machine(norm_system, machine or platform.machine())
        home = cls.codex_home(codex_home)
        pin = cls.pin_for(norm_system, norm_machine)
        if pin is not None and cls.is_installed(home, norm_system, norm_machine):
            exe = home / BROWSER_SUBDIR / BIN_SUBDIR / pin["relative_executable"]
            cls._say(f"✅ Pinned clean browser ({pin['version']}): {exe}")
            cls._print_linux_sandbox_hint(exe, norm_system)
        elif pin is not None:
            cls._say(
                f"⚠️  Pinned clean browser ({pin['version']}) is not installed in "
                f"{cls.bin_dir(home)} (`ragon-admin browser install`)."
            )
        else:
            cls._say("⚠️  No pinned clean-browser build is defined for this platform.")

        candidates = cls.system_candidates(norm_system)
        if candidates:
            cls._say("💡 System Chromium-family browsers detected:")
            for candidate in candidates:
                cls._say(f"   - {candidate}")
        return 0

    # -- Linux AppArmor user-namespace profile (`ragon-admin host check|setup`) ------------------

    @classmethod
    def userns_restricted(cls) -> bool:
        """Report whether the kernel restricts unprivileged user namespaces via AppArmor.

        Returns:
            bool: True when `/proc/sys/kernel/apparmor_restrict_unprivileged_userns` is `1`.
        """
        try:
            return Path(USERNS_SYSCTL).read_text(encoding="utf-8").strip() == SYSCTL_RESTRICTED
        except OSError:
            return False

    @classmethod
    def trusted_linux_binary(
        cls,
        codex_home: Path | None = None,
        machine: str | None = None,
    ) -> Path | None:
        """Return the installed Linux clean-browser binary only when its path and ancestry are safe.

        Refuses symlinks, untrusted ownership or group/world-writable directories, paths outside
        the target account's home directory, and any character that AppArmor syntax treats as
        quoting or globbing.

        Args:
            codex_home: Optional `CODEX_HOME` override.
            machine: Optional CPU architecture override.

        Returns:
            Path | None: Verified absolute binary path, or None when absent or untrusted.
        """
        uid, user_home = cls._target_account()
        home = cls.codex_home(codex_home)
        if not home.is_absolute() or not cls._is_within(home, user_home):
            return None
        if not cls.is_installed(codex_home=home, system=SYSTEM_LINUX, machine=machine):
            return None
        exe = cls.executable_path(codex_home=home, system=SYSTEM_LINUX, machine=machine)
        if exe is None or SAFE_APPARMOR_PATH.fullmatch(str(exe)) is None:
            return None
        if not cls._trusted_ancestry(exe, home, uid):
            return None
        return exe

    @classmethod
    def profiles_attaching(cls, binary: str, apparmor_dir: Path | None = None) -> list[str]:
        """List AppArmor profile files in `apparmor_dir` whose profile header attaches to `binary`.

        Args:
            binary: Absolute executable path.
            apparmor_dir: Optional directory override (`/etc/apparmor.d` by default).

        Returns:
            list[str]: Sorted profile file paths attaching to `binary`.
        """
        directory = apparmor_dir if apparmor_dir is not None else Path(APPARMOR_DIR)
        found: list[str] = []
        try:
            entries = sorted(directory.iterdir())
        except OSError:
            return found
        for entry in entries:
            if not entry.is_file():
                continue
            if cls._file_attaches_to(entry, binary):
                found.append(str(entry))
        return found

    @classmethod
    def covering_profile(cls, binary: str, apparmor_dir: Path | None = None) -> str | None:
        """Find a single non-conflicting AppArmor profile file granting `userns` to `binary`.

        Args:
            binary: Absolute executable path.
            apparmor_dir: Optional directory override (`/etc/apparmor.d` by default).

        Returns:
            str | None: Covering profile path, or None when uncovered or conflicted.
        """
        attaching = cls.profiles_attaching(binary, apparmor_dir=apparmor_dir)
        if len(attaching) != 1:
            return None
        try:
            text = Path(attaching[0]).read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None
        return attaching[0] if USERNS_RULE in text else None

    @classmethod
    def apparmor_profile_text(cls, binary: str) -> str:
        """Render `/etc/apparmor.d/ragon-browser` for `binary`.

        Args:
            binary: Safe, verified absolute path to the Linux clean-browser executable.

        Returns:
            str: AppArmor profile granting `userns` to `binary`.

        Raises:
            ValueError: If `binary` contains unsafe AppArmor path characters.
        """
        if SAFE_APPARMOR_PATH.fullmatch(binary) is None:
            raise ValueError(f"Unsafe AppArmor attachment path: {binary!r}")
        return (
            "# Written by `ragon-admin host setup` (Ragon by Dreamference). It lets the pinned\n"
            "# clean browser create the user namespace Chromium's sandbox needs, which Ubuntu\n"
            "# otherwise refuses to programs without a profile\n"
            "# (kernel.apparmor_restrict_unprivileged_userns=1).\n"
            "\n"
            "abi <abi/4.0>,\n"
            "include <tunables/global>\n"
            "\n"
            f'profile {BROWSER_PROFILE_NAME} "{binary}" flags=(unconfined) {{\n'
            "  userns,\n"
            "\n"
            "  # Site-specific additions and overrides. See local/README for details.\n"
            f"  include if exists <local/{BROWSER_PROFILE_NAME}>\n"
            "}\n"
        )

    @classmethod
    def staged_apparmor_profile(cls, binary: str) -> Path:
        """Stage the rendered AppArmor profile under `~/.cache/dreamference/apparmor/`.

        Args:
            binary: Verified absolute path to the Linux clean-browser executable.

        Returns:
            Path: Path to `~/.cache/dreamference/apparmor/ragon-browser`.
        """
        _, user_home = cls._target_account()
        staged = user_home / ".cache" / "dreamference" / "apparmor" / BROWSER_PROFILE_NAME
        staged.parent.mkdir(parents=True, exist_ok=True)
        staged.write_text(cls.apparmor_profile_text(binary), encoding="utf-8")
        return staged

    @classmethod
    def linux_apparmor_step(
        cls,
        codex_home: Path | None = None,
        machine: str | None = None,
        apparmor_dir: Path | None = None,
    ) -> dict[str, object] | None:
        """Build the `HostSafetySetup` step for the Linux clean browser's AppArmor `userns` profile.

        Args:
            codex_home: Optional `CODEX_HOME` override.
            machine: Optional CPU architecture override.
            apparmor_dir: Optional `/etc/apparmor.d` override.

        Returns:
            dict[str, object] | None: Step dictionary for `HostSafetySetup`, or None when not on
            Linux, when user namespaces are unrestricted, when no trusted user-local clean browser
            is installed, or when a profile already covers it.
        """
        if cls._normalize_system(sys.platform) != SYSTEM_LINUX or not cls.userns_restricted():
            return None
        binary_path = cls.trusted_linux_binary(codex_home=codex_home, machine=machine)
        if binary_path is None:
            return None
        binary = str(binary_path)
        directory = apparmor_dir if apparmor_dir is not None else Path(APPARMOR_DIR)
        if cls.covering_profile(binary, apparmor_dir=directory) is not None:
            return None

        target_profile = directory / BROWSER_PROFILE_NAME
        others = [
            path
            for path in cls.profiles_attaching(binary, apparmor_dir=directory)
            if Path(path).name != BROWSER_PROFILE_NAME
        ]
        why = (
            "Ubuntu refuses a user namespace to programs without an AppArmor profile "
            "(kernel.apparmor_restrict_unprivileged_userns=1), and Ragon never runs "
            "the clean browser without its sandbox"
        )
        if others:
            return {
                "name": BROWSER_SANDBOX_STEP_NAME,
                "why": why,
                "manual": (
                    f"{others[0]} already attaches to {binary} without `userns,` (or alongside a "
                    f"second profile); update {others[0]} to include `userns,` and reload it with "
                    f"`sudo apparmor_parser -r {others[0]}`."
                ),
            }
        staged = cls.staged_apparmor_profile(binary)
        return {
            "name": BROWSER_SANDBOX_STEP_NAME,
            "why": why,
            "commands": [
                [
                    "install",
                    "-m",
                    "644",
                    "-o",
                    "root",
                    "-g",
                    "root",
                    str(staged),
                    str(target_profile),
                ],
                ["apparmor_parser", "-r", str(target_profile)],
            ],
        }

    # -- private helpers -------------------------------------------------------------------------

    @staticmethod
    def _normalize_system(raw: str) -> str:
        lowered = raw.lower()
        if lowered.startswith(SYSTEM_LINUX):
            return SYSTEM_LINUX
        if lowered.startswith(SYSTEM_DARWIN):
            return SYSTEM_DARWIN
        return lowered

    @staticmethod
    def _normalize_machine(norm_system: str, raw: str) -> str:
        lowered = raw.lower()
        if lowered in (ARCH_AARCH64, ARCH_ARM64):
            return ARCH_ARM64 if norm_system == SYSTEM_DARWIN else ARCH_AARCH64
        if lowered in (ARCH_X86_64, ARCH_AMD64):
            return ARCH_X86_64
        return lowered

    @staticmethod
    def _target_account() -> tuple[int, Path]:
        euid = os.geteuid() if hasattr(os, "geteuid") else -1
        sudo_user = os.environ.get("SUDO_USER", "")
        if euid == ROOT_UID and sudo_user:
            import pwd  # POSIX only; root with SUDO_USER never happens on Windows

            with contextlib.suppress(KeyError):
                entry = pwd.getpwnam(sudo_user)
                return entry.pw_uid, Path(entry.pw_dir)
        return euid, Path.home()

    @staticmethod
    def _is_within(child: Path, parent: Path) -> bool:
        try:
            child.relative_to(parent)
        except ValueError:
            return False
        return True

    @staticmethod
    def _is_regular_non_symlink(path: Path) -> bool:
        try:
            meta = path.lstat()
        except OSError:
            return False
        return (
            not stat.S_ISLNK(meta.st_mode)
            and stat.S_ISREG(meta.st_mode)
            and (os.name == WINDOWS_OS_NAME or (meta.st_mode & GROUP_OTHER_WRITE_MASK) == 0)
        )

    @classmethod
    def _trusted_ancestry(cls, exe: Path, codex_home: Path, uid: int) -> bool:
        current = Path("/")
        for part in exe.parts[1:]:
            current = current / part
            if not cls._trusted_component(current, exe, codex_home, uid):
                return False
        return exe.parts != ("/",)

    @classmethod
    def _trusted_component(cls, current: Path, exe: Path, codex_home: Path, uid: int) -> bool:
        try:
            meta = current.lstat()
        except OSError:
            return False
        if stat.S_ISLNK(meta.st_mode) or meta.st_uid not in (ROOT_UID, uid):
            return False
        if current == exe:
            return (
                stat.S_ISREG(meta.st_mode)
                and (meta.st_mode & EXEC_ANY_MASK) != 0
                and (meta.st_mode & GROUP_OTHER_WRITE_MASK) == 0
            )
        if not stat.S_ISDIR(meta.st_mode):
            return False
        inside_codex = cls._is_within(current, codex_home)
        sticky = (meta.st_mode & stat.S_ISVTX) != 0
        return (meta.st_mode & GROUP_OTHER_WRITE_MASK) == 0 or (sticky and not inside_codex)

    @staticmethod
    def _file_attaches_to(profile_file: Path, binary: str) -> bool:
        quoted = f'"{binary}"'
        try:
            lines = profile_file.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            return False
        for raw_line in lines:
            stripped = raw_line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            if stripped.startswith("profile "):
                rest = stripped[len("profile ") :].split("flags=", 1)[0].split("{", 1)[0].strip()
                if rest in (quoted, binary) or rest.endswith((f" {quoted}", f" {binary}")):
                    return True
            elif stripped.startswith((quoted, f"{binary} ")) and OPEN_BRACE in stripped:
                return True
        return False

    @classmethod
    def _prepare_bin_dir(cls, codex_home: Path) -> Path | None:
        if codex_home.is_symlink():
            cls._say(f"❌ Refusing symlinked CODEX_HOME: {codex_home}", err=True)
            return None
        codex_home.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        browser_root = codex_home / BROWSER_SUBDIR
        bin_root = browser_root / BIN_SUBDIR
        for directory in (browser_root, bin_root):
            if directory.is_symlink():
                cls._say(f"❌ Refusing symlinked browser directory: {directory}", err=True)
                return None
            directory.mkdir(exist_ok=True, mode=PRIVATE_DIR_MODE)
            directory.chmod(PRIVATE_DIR_MODE)
        return bin_root

    @classmethod
    def _download_and_install(cls, bin_root: Path, pin: dict[str, str]) -> bool:
        if AirgappedResolver.level() != AIRGAPPED_OFF:
            cls._say(
                "❌ Refusing to download the clean browser: `/airgapped on` forbids network access.\n"
                f"   Fetch {pin['url']}\n"
                f"   (SHA-256: {pin['sha256']})\n"
                "   on a connected machine, transfer the `.zip` here, and run:\n"
                f"   ragon-admin browser install --from {pin['archive_name']}",
                err=True,
            )
            return False
        cls._say(
            f"⬇️  Downloading Chrome for Testing {pin['version']} ({pin['platform_key']}): {pin['url']}"
        )
        fd, temp_name = tempfile.mkstemp(dir=bin_root, prefix=".cft-download-", suffix=".zip")
        os.close(fd)
        temp_path = Path(temp_name)
        temp_path.chmod(PRIVATE_FILE_MODE)
        try:
            try:
                cls._download_to_file(pin["url"], temp_path)
            except OSError as error:
                cls._say(f"❌ Could not download {pin['archive_name']}: {error}", err=True)
                return False
            return cls._install_from_local_archive(temp_path, bin_root, pin)
        finally:
            with contextlib.suppress(OSError):
                temp_path.unlink()

    @classmethod
    def _download_to_file(cls, url: str, destination: Path) -> None:
        with (
            urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT_SECONDS) as response,
            destination.open("wb") as handle,
        ):
            headers = getattr(response, "headers", None)
            declared = headers.get("Content-Length") if headers is not None else None
            if declared and declared.isdigit() and int(declared) > MAX_ARCHIVE_BYTES:
                raise OSError(f"Archive size {declared} exceeds {MAX_ARCHIVE_BYTES} bytes")
            total_bytes = 0
            while chunk := response.read(STREAM_CHUNK_BYTES):
                total_bytes += len(chunk)
                if total_bytes > MAX_ARCHIVE_BYTES:
                    raise OSError(f"Archive download exceeds {MAX_ARCHIVE_BYTES} bytes")
                handle.write(chunk)

    @classmethod
    def _install_from_local_archive(
        cls,
        archive_path: Path,
        bin_root: Path,
        pin: dict[str, str],
    ) -> bool:
        if not archive_path.is_file():
            cls._say(f"❌ Archive not found: {archive_path}", err=True)
            return False
        try:
            archive_size = archive_path.stat().st_size
        except OSError as error:
            cls._say(f"❌ Could not stat {archive_path}: {error}", err=True)
            return False
        if archive_size > MAX_ARCHIVE_BYTES:
            cls._say(
                f"❌ {archive_path.name}: size {archive_size} exceeds {MAX_ARCHIVE_BYTES} bytes; "
                "refusing to read.",
                err=True,
            )
            return False
        digest = cls.sha256_file(archive_path)
        if digest != pin["sha256"]:
            cls._say(
                f"❌ {archive_path.name}: SHA-256 {digest} does not match pinned "
                f"{pin['sha256']}; refusing to extract.",
                err=True,
            )
            return False
        return cls._extract_and_activate(archive_path, bin_root, pin)

    @staticmethod
    def _win_io_path(path: Path) -> Path:
        if os.name != WINDOWS_OS_NAME:
            return path
        raw = str(path.absolute())
        return path if raw.startswith(WIN_VERBATIM_PREFIX) else Path(WIN_VERBATIM_PREFIX + raw)

    @staticmethod
    def _strip_verbatim(raw: str) -> str:
        return raw.removeprefix(WIN_VERBATIM_PREFIX)

    @classmethod
    def _extract_and_activate(
        cls,
        archive_path: Path,
        bin_root: Path,
        pin: dict[str, str],
    ) -> bool:
        bin_root = cls._win_io_path(bin_root)
        staging_dir = Path(tempfile.mkdtemp(dir=bin_root, prefix=".cft-stage-"))
        staging_dir.chmod(PRIVATE_DIR_MODE)
        try:
            if not cls._extract_verified_zip(archive_path, staging_dir, pin):
                return False
            staged_top = staging_dir / pin["top_dir"]
            staged_exe = staging_dir / pin["relative_executable"]
            if not cls._is_regular_non_symlink(staged_exe) or not os.access(staged_exe, os.X_OK):
                cls._say(
                    f"❌ Archive is missing executable {pin['relative_executable']}.",
                    err=True,
                )
                return False
            cls._swap_tree(staged_top, bin_root / pin["top_dir"])
            cls._write_link_and_stamp(bin_root, pin)
            return True
        finally:
            shutil.rmtree(staging_dir, ignore_errors=True)

    @classmethod
    def _extract_verified_zip(
        cls,
        archive_path: Path,
        staging_dir: Path,
        pin: dict[str, str],
    ) -> bool:
        staging_dir = cls._win_io_path(staging_dir)
        top_dir = pin["top_dir"]
        ok = False
        try:
            with zipfile.ZipFile(archive_path) as archive:
                members = archive.infolist()
                if not cls._declared_size_within_limit(members):
                    return False
                remaining_bytes = [MAX_UNCOMPRESSED_BYTES]
                if not all(
                    cls._extract_one_member(
                        archive, info, staging_dir, top_dir, pin, remaining_bytes
                    )
                    for info in members
                ):
                    return False
            ok = cls._verify_extracted_tree(staging_dir, top_dir)
            return ok
        except (zipfile.BadZipFile, OSError, UnicodeDecodeError) as error:
            cls._say(f"❌ Could not unpack {archive_path.name}: {error}", err=True)
            return False
        finally:
            if not ok:
                shutil.rmtree(staging_dir, ignore_errors=True)

    @classmethod
    def _declared_size_within_limit(cls, members: list[zipfile.ZipInfo]) -> bool:
        if any(info.file_size < 0 for info in members):
            cls._say("❌ Corrupt negative member size in archive.", err=True)
            return False
        if sum(info.file_size for info in members) > MAX_UNCOMPRESSED_BYTES:
            cls._say(
                f"❌ Archive uncompressed size exceeds {MAX_UNCOMPRESSED_BYTES} bytes.",
                err=True,
            )
            return False
        return True

    @classmethod
    def _extract_one_member(
        cls,
        archive: zipfile.ZipFile,
        info: zipfile.ZipInfo,
        staging_dir: Path,
        top_dir: str,
        pin: dict[str, str],
        remaining_bytes: list[int] | None = None,
    ) -> bool:
        unix_mode = info.external_attr >> ZIP_ATTR_SHIFT
        is_symlink = stat.S_ISLNK(unix_mode)
        rel = cls._validated_member_path(info.filename, top_dir)
        if rel is None or (info.is_dir() and is_symlink):
            cls._say(f"❌ Unsafe path in archive: {info.filename!r}", err=True)
            return False
        top_root = cls._confined_top_root(staging_dir, top_dir, rel, is_dir=info.is_dir())
        if top_root is None:
            cls._say(f"❌ Unsafe member destination in archive: {info.filename!r}", err=True)
            return False
        destination = staging_dir / rel
        if info.is_dir():
            destination.mkdir(parents=True, exist_ok=True, mode=EXEC_FILE_MODE)
            return True
        destination.parent.mkdir(parents=True, exist_ok=True, mode=EXEC_FILE_MODE)
        if not cls._resolves_within(destination.parent, top_root):
            cls._say(f"❌ Unsafe parent directory in archive: {info.filename!r}", err=True)
            return False
        if is_symlink:
            return cls._extract_symlink_member(archive, info, rel, destination, top_root)
        budget = remaining_bytes if remaining_bytes is not None else [MAX_UNCOMPRESSED_BYTES]
        is_exec = (unix_mode & EXEC_ANY_MASK) != 0 or rel.as_posix() == pin["relative_executable"]
        mode = EXEC_FILE_MODE if is_exec else REGULAR_FILE_MODE
        return cls._write_regular_member(archive, info, destination, mode, budget)

    @classmethod
    def _confined_top_root(
        cls,
        staging_dir: Path,
        top_dir: str,
        rel: PurePosixPath,
        *,
        is_dir: bool,
    ) -> Path | None:
        if (len(rel.parts) == 1 and not is_dir) or not cls._has_safe_member_ancestry(
            staging_dir, rel, is_dir=is_dir
        ):
            return None
        try:
            staging_root = staging_dir.resolve()
            top_root = (staging_dir / top_dir).resolve(strict=False)
        except (OSError, RuntimeError):
            return None
        if not cls._resolves_within(top_root, staging_root, strict_child=True):
            return None
        destination = staging_dir / rel
        confined = (
            cls._resolves_within(destination, top_root)
            if len(rel.parts) == 1
            else (
                cls._resolves_within(destination.parent, top_root)
                and cls._resolves_within(destination, top_root, strict_child=True)
            )
        )
        return top_root if confined else None

    @classmethod
    def _has_safe_member_ancestry(
        cls,
        staging_dir: Path,
        rel: PurePosixPath,
        *,
        is_dir: bool,
    ) -> bool:
        if not cls._is_real_dir(staging_dir):
            return False
        current = staging_dir
        last_index = len(rel.parts) - 1
        for index, part in enumerate(rel.parts):
            current = current / part
            try:
                meta = current.lstat()
            except FileNotFoundError:
                return True
            except OSError:
                return False
            must_be_existing_dir = index < last_index or is_dir
            if stat.S_ISLNK(meta.st_mode) or not (
                must_be_existing_dir and stat.S_ISDIR(meta.st_mode)
            ):
                return False
        return True

    @classmethod
    def _symlink_targets_dir_in_archive(
        cls,
        archive: zipfile.ZipFile,
        rel: PurePosixPath,
        target: str,
    ) -> bool:
        links: dict[str, str] = {}
        names: list[str] = []
        for member in archive.infolist():
            names.append(member.filename)
            if stat.S_ISLNK(member.external_attr >> ZIP_ATTR_SHIFT):
                with contextlib.suppress(UnicodeDecodeError):
                    links[member.filename.rstrip("/")] = archive.read(member).decode("utf-8")
        current = cls._join_posix_rel(rel.parent, target)
        for _ in range(MAX_ARCHIVE_LINK_HOPS):
            replaced = cls._expand_one_archive_link(current, links)
            if replaced is None:
                break
            current = replaced
        prefix = current.rstrip("/") + "/"
        return any(name.startswith(prefix) for name in names)

    @staticmethod
    def _join_posix_rel(base: PurePosixPath, target: str) -> str:
        parts = list(base.parts)
        for part in PurePosixPath(target).parts:
            if part in ("", CUR_DIR_PART):
                continue
            if part == PARENT_DIR_PART:
                if parts:
                    parts.pop()
            else:
                parts.append(part)
        return "/".join(parts)

    @classmethod
    def _expand_one_archive_link(cls, current: str, links: dict[str, str]) -> str | None:
        parts = PurePosixPath(current).parts
        for idx in range(1, len(parts) + 1):
            prefix = "/".join(parts[:idx])
            if prefix in links:
                base = cls._join_posix_rel(PurePosixPath(prefix).parent, links[prefix])
                tail = "/".join(parts[idx:])
                return f"{base}/{tail}" if tail else base
        return None

    @classmethod
    def _extract_symlink_member(
        cls,
        archive: zipfile.ZipFile,
        info: zipfile.ZipInfo,
        rel: PurePosixPath,
        destination: Path,
        top_root: Path,
    ) -> bool:
        if info.file_size < 0 or info.file_size > MAX_SYMLINK_TARGET_BYTES:
            cls._say(f"❌ Unsafe symlink size in archive: {info.filename!r}", err=True)
            return False
        raw_target = archive.read(info)
        if len(raw_target) > MAX_SYMLINK_TARGET_BYTES:
            cls._say(f"❌ Unsafe symlink size in archive: {info.filename!r}", err=True)
            return False
        target = raw_target.decode("utf-8")
        if not cls._safe_symlink_target(rel, target, rel.parts[0]) or not cls._resolves_within(
            destination.parent / target,
            top_root,
            strict_child=True,
        ):
            cls._say(f"❌ Unsafe symlink target in archive: {target!r}", err=True)
            return False
        target_path = destination.parent / target
        is_dir = target_path.is_dir() or (
            os.name == WINDOWS_OS_NAME and cls._symlink_targets_dir_in_archive(archive, rel, target)
        )
        link_target = target.replace("/", "\\") if os.name == WINDOWS_OS_NAME else target
        destination.symlink_to(link_target, target_is_directory=is_dir)
        if not cls._resolves_within(destination, top_root, strict_child=True):
            cls._say(f"❌ Symlink escapes staging tree: {info.filename!r}", err=True)
            return False
        return True

    @classmethod
    def _write_regular_member(
        cls,
        archive: zipfile.ZipFile,
        info: zipfile.ZipInfo,
        destination: Path,
        mode: int,
        remaining_bytes: list[int],
    ) -> bool:
        if info.file_size < 0 or info.file_size > remaining_bytes[0]:
            cls._say(
                f"❌ Archive uncompressed size exceeds {MAX_UNCOMPRESSED_BYTES} bytes.",
                err=True,
            )
            return False
        open_flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
        with (
            archive.open(info) as source,
            os.fdopen(os.open(destination, open_flags, mode), "wb") as handle,
        ):
            if hasattr(os, "fchmod"):
                os.fchmod(handle.fileno(), mode)
            while chunk := source.read(STREAM_CHUNK_BYTES):
                remaining_bytes[0] -= len(chunk)
                if remaining_bytes[0] < 0:
                    cls._say(
                        f"❌ Archive uncompressed size exceeds {MAX_UNCOMPRESSED_BYTES} bytes.",
                        err=True,
                    )
                    return False
                handle.write(chunk)
        return True

    @classmethod
    def _verify_extracted_tree(cls, staging_dir: Path, top_dir: str) -> bool:
        staged_top = staging_dir / top_dir
        if not cls._is_real_dir(staging_dir) or not cls._is_real_dir(staged_top):
            return False
        try:
            root_entries = [child.name for child in staging_dir.iterdir()]
            top_root = staged_top.resolve(strict=False)
            if root_entries != [top_dir]:
                return False
            for dirpath, dirnames, filenames in os.walk(
                staging_dir,
                onerror=cls._raise_os_error,
                followlinks=False,
            ):
                if not cls._entries_confined(
                    Path(dirpath), (*dirnames, *filenames), staged_top, top_root
                ):
                    return False
        except (OSError, RuntimeError):
            return False
        return True

    @classmethod
    def _entries_confined(
        cls,
        dirpath: Path,
        names: tuple[str, ...],
        staged_top: Path,
        top_root: Path,
    ) -> bool:
        for name in names:
            entry = dirpath / name
            if entry == staged_top:
                continue
            if not cls._is_confined_staged_entry(entry, top_root):
                cls._say(f"❌ Extracted entry escapes staging tree: {entry.name!r}", err=True)
                return False
        return True

    @classmethod
    def _is_confined_staged_entry(cls, entry: Path, top_root: Path) -> bool:
        try:
            meta = entry.lstat()
        except OSError:
            return False
        mode = meta.st_mode
        if not (stat.S_ISLNK(mode) or stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
            return False
        return cls._resolves_within(entry, top_root, strict_child=True)

    @staticmethod
    def _is_real_dir(path: Path) -> bool:
        try:
            meta = path.lstat()
        except OSError:
            return False
        return not stat.S_ISLNK(meta.st_mode) and stat.S_ISDIR(meta.st_mode)

    @classmethod
    def _resolve_windows_chain(cls, candidate: Path) -> Path | None:
        clean = Path(cls._strip_verbatim(str(candidate.absolute())))
        current = Path(clean.anchor)
        queue = list(clean.parts[1:])
        hops = 0
        while queue:
            part = queue.pop(0)
            if part in ("", CUR_DIR_PART):
                continue
            if part == PARENT_DIR_PART:
                current = current.parent
                continue
            step = current / part
            io_step = cls._win_io_path(step)
            try:
                meta = io_step.lstat()
            except FileNotFoundError:
                current = step
                continue
            if stat.S_ISLNK(meta.st_mode):
                hops += 1
                if hops > MAX_SYMLINK_HOPS:
                    return None
                raw = cls._strip_verbatim(str(io_step.readlink()))
                if raw.startswith(("/", "\\")) or Path(raw).drive:
                    return None
                queue = list(PurePosixPath(raw.replace("\\", "/")).parts) + queue
                continue
            current = step
        return current

    @classmethod
    def _resolves_within(
        cls,
        candidate: Path,
        confined_root: Path,
        *,
        strict_child: bool = False,
    ) -> bool:
        try:
            if os.name == WINDOWS_OS_NAME:
                resolved_win = cls._resolve_windows_chain(candidate)
                root_win = cls._resolve_windows_chain(confined_root)
                if resolved_win is None or root_win is None:
                    return False
                resolved, confined_root = resolved_win, root_win
            else:
                resolved = candidate.resolve(strict=False)
        except (OSError, RuntimeError):
            return False
        if strict_child and resolved == confined_root:
            return False
        return cls._is_within(resolved, confined_root)

    @staticmethod
    def _raise_os_error(error: OSError) -> None:
        raise error

    @staticmethod
    def _validated_member_path(member_name: str, top_dir: str) -> PurePosixPath | None:
        if NUL_CHAR in member_name or BACKSLASH_CHAR in member_name or member_name.startswith("/"):
            return None
        pure = PurePosixPath(member_name)
        parts = pure.parts
        if not parts or parts[0] != top_dir or PARENT_DIR_PART in parts or CUR_DIR_PART in parts:
            return None
        return pure

    @staticmethod
    def _safe_symlink_target(member_rel: PurePosixPath, target: str, top_dir: str) -> bool:
        if not target or NUL_CHAR in target or BACKSLASH_CHAR in target or target.startswith("/"):
            return False
        resolved: list[str] = list(member_rel.parent.parts)
        for part in PurePosixPath(target).parts:
            if part in ("", CUR_DIR_PART):
                continue
            if part == PARENT_DIR_PART:
                if len(resolved) <= 1:
                    return False
                resolved.pop()
            else:
                resolved.append(part)
        return len(resolved) > 1 and resolved[0] == top_dir

    @staticmethod
    def _swap_tree(staged_top: Path, final_top: Path) -> None:
        backup = final_top.parent / f".{final_top.name}.old"
        shutil.rmtree(backup, ignore_errors=True)
        if final_top.exists() or final_top.is_symlink():
            final_top.replace(backup)
        try:
            staged_top.replace(final_top)
        except OSError:
            if backup.exists():
                backup.replace(final_top)
            raise
        finally:
            shutil.rmtree(backup, ignore_errors=True)

    @staticmethod
    def _write_link_and_stamp(bin_root: Path, pin: dict[str, str]) -> None:
        # Windows can run chrome.exe in place with its DLLs and needs no symlink privilege.
        if pin["platform_key"] != WINDOWS_PIN_KEY:
            temp_link = bin_root / f".{CHROMIUM_LINK_NAME}.new"
            with contextlib.suppress(OSError):
                temp_link.unlink()
            temp_link.symlink_to(pin["relative_executable"])
            temp_link.replace(bin_root / CHROMIUM_LINK_NAME)

        temp_stamp = bin_root / f"{STAMP_FILE_NAME}.new"
        with contextlib.suppress(OSError):
            temp_stamp.unlink()
        fd = os.open(temp_stamp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_FILE_MODE)
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(
                {
                    "version": pin["version"],
                    "platform_key": pin["platform_key"],
                    "sha256": pin["sha256"],
                    "relative_executable": pin["relative_executable"],
                },
                handle,
                indent=2,
            )
            handle.write("\n")
        temp_stamp.replace(bin_root / STAMP_FILE_NAME)

    @classmethod
    def _print_linux_sandbox_hint(cls, exe: Path, norm_system: str) -> None:
        if norm_system == SYSTEM_DARWIN:
            cls._say(f"💡 {MACOS_NO_SANDBOX_NOTE}")
            return
        if norm_system != SYSTEM_LINUX or not cls.userns_restricted():
            return
        if cls.covering_profile(str(exe)) is None:
            cls._say(
                "💡 Chromium's user-namespace sandbox needs an AppArmor profile on this Linux "
                "host; run `ragon-admin host setup` once (Ragon never disables the sandbox)."
            )

    @staticmethod
    def _say(text: str = "", *, err: bool = False) -> None:
        stream = sys.stderr if err else sys.stdout
        stream.write(f"{text}\n")
        stream.flush()
