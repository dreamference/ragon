"""Ragon-Branded Codex Builder for Dreamference.

This module provides the CodexBrandedBuilder class, which turns the pinned `codex/` submodule (a
fork of openai/codex at a stable release tag) into `ragon`, the terminal agent. It is Codex with
Ragon's branding and with the launcher in `ragon-rs/` compiled in, so it finds the local model
server and configures itself with no Python involved.

The submodule is never modified. Each build exports the pinned commit with `git archive` into a
scratch tree, applies the patch series in `codex-patches/` there with `git apply`, and compiles that
tree, after copying `ragon-rs/` in beside the workspace crates as `codex-rs/ragon` -- so the fork
stays byte-identical to upstream and moving to a newer release is a submodule
bump plus whatever patch hunks stop applying. Only `codex-rs/` is exported: it is the whole Rust
workspace, and the rest of the repository (the npm wrapper, Bazel files, SDKs) plays no part in a
Cargo build.

The compiled output is keyed by the source commit, the patch contents and the launcher's source, so an unchanged tree is
not rebuilt, and Cargo's target directory is kept across builds so a patch edit recompiles only the
crates it touches rather than the several hundred dependencies beneath them.

The agent's web commands, `ragon-search` and `ragon-fetch`, are built here too, from the
standalone crate `ragon-web-rs/`: a separate Cargo build with its own lockfile, target directory
and stamp, installed beside `ragon`, so either can be rebuilt without the other.

All of that needs a checkout. A machine installed from a release (`install.sh`) has the package
from a wheel and the binaries from the release's assets, with no `codex/`, `codex-patches/` or
crate directories beside it; `has_source()` tells the two apart, and without source the installed
binaries count as current, since there is nothing here they could be rebuilt from.
"""

import hashlib
import importlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Final

REPO_ROOT: Final[str] = str(Path(__file__).absolute().parents[2])
CODEX_SUBMODULE_DIR: Final[str] = str(Path(REPO_ROOT, "codex"))
CODEX_PATCH_DIR: Final[str] = str(Path(REPO_ROOT, "codex-patches"))

# The exported workspace's lockfile: upstream's own pins plus those of the crates ragon-rs/ brings in,
# which upstream's lock cannot hold. Without it every build resolved ragon-rs's third-party crates
# (pgp, mdns-sd and some fifty more) afresh from crates.io, so a release could ship whatever version
# was newest that day. Cargo keeps every entry the lock has; it rewrites only the workspace crates'
# own version, which stamp_version changes. It is made for one submodule commit and is refreshed
# with it (docs/dev/codex-build.md).
CODEX_LOCKFILE: Final[str] = str(Path(CODEX_PATCH_DIR) / "Cargo.lock")
CODEX_LOCKFILE_COMMIT: Final[str] = "064c6b8c737f5b41d171fdda80bd9ef10ad06eb3"

# Generated from the patched app-server protocol for the CLI's schema exports.
EXPERIMENTAL_PROTOCOL_EXPORT: Final[Path] = (
    Path(CODEX_PATCH_DIR) / "app-server-exports-experimental.json.zst"
)
STABLE_PROTOCOL_EXPORT: Final[Path] = Path(CODEX_PATCH_DIR) / "app-server-exports-stable.json.zst"

# The launcher crate. It is Dreamference's own Rust, so it lives here as source rather than inside a
# patch, and is copied into the exported tree where patch 0002's dependency line expects it.
RAGON_CRATE_DIR: Final[str] = str(Path(REPO_ROOT, "ragon-rs"))
RAGON_CRATE_DEST: Final[str] = str(Path("codex-rs", "ragon"))
# Crates that carry an empty `[workspace]` table so they build standalone (the macOS workflow has no
# Codex workspace) but are path members inside the export, where a second workspace root makes
# cargo refuse ("multiple workspace roots"). The export drops the table from these.
STANDALONE_WORKSPACE_CRATES: Final[tuple[str, ...]] = ("desk", "safegit")
# The directory Cargo keeps its build output in. It is excluded from the source listings that key
# a build, so a local build output never changes the key of the next build.
CARGO_TARGET_DIR_NAME: Final[str] = "target"
IGNORED_CRATE_DIRS: Final[tuple[str, ...]] = (CARGO_TARGET_DIR_NAME, "__pycache__")
AUTOMATIONS_CONTRACT_DIR: Final[str] = str(
    Path(REPO_ROOT, "contracts", "ragon-rs-automations", "v1")
)
AUTOMATIONS_CONTRACT_DEST: Final[str] = str(
    Path("codex-rs", "contracts", "ragon-rs-automations", "v1")
)
AUTOMATIONS_CONTRACT_ID: Final[str] = "ragon-rs-automations@1"

# The release the patches are written against. The submodule is pinned to this tag's commit; the
# constant exists so a mismatch can be reported by name rather than as a hunk that fails to apply.
CODEX_RELEASE_TAG: Final[str] = "rust-v0.158.0"

# Cargo's target directory inside it holds several hundred compiled dependencies.
BUILD_CACHE_DIR: Final[str] = str(Path("~/.cache/dreamference/ragon-codex").expanduser())
INSTALL_SUBDIR: Final[Path] = Path(".local/share/dreamference/ragon")
INSTALL_DIR: Final[str] = str(Path.home() / INSTALL_SUBDIR)

# Cargo still builds the binary as `codex` -- renaming the [[bin]] and `default-run` would be two
# more patch hunks for a name the builder can simply give the file when it installs it. Codex's
# own help and --version already say `ragon` (patch 0001 sets clap's name and bin_name).
CARGO_BIN_NAME: Final[str] = "codex"
BRANDED_EXECUTABLE_NAME: Final[str] = "ragon"

# Where the user types `ragon`. A symlink rather than a copy, because Codex finds
# codex-code-mode-host next to its own executable, and it resolves that through the link.
PATH_LINK: Final[str] = str(Path("~/.local/bin/ragon").expanduser())

# Where `ragon-admin` and the web commands become reachable from any shell -- including the one
# `ragon` runs the model's commands in. The prompt tells the model to use `ragon-search`,
# `ragon-fetch` and `ragon-admin gmail` for web and mail access, but the commands only existed
# inside the repository's virtualenv, so every such call ended in "command not found" (exit 127).
ADMIN_PATH_LINK: Final[str] = str(Path("~/.local/bin/ragon-admin").expanduser())
SEARCH_PATH_LINK: Final[str] = str(Path("~/.local/bin/ragon-search").expanduser())
FETCH_PATH_LINK: Final[str] = str(Path("~/.local/bin/ragon-fetch").expanduser())

# The delegation plugin starts `ragon-delegate mcp`, not `ragon delegate mcp`: the installed `ragon` can be
# replaced by an older pinned build (the benchmark harness does) that has no `delegate` command.
DELEGATE_PATH_LINK: Final[str] = str(Path.home() / ".local" / "bin" / "ragon-delegate")

# The agent's web commands, `ragon-search` and `ragon-fetch`: a small Rust crate of its own rather
# than part of the launcher, so changing them never relinks Codex, and a static binary rather than
# a console script, so they do not depend on this virtualenv. Built with its own lockfile into its
# own target directory, installed beside `ragon`, and stamped separately from the Codex build.
WEB_CRATE_DIR: Final[str] = str(Path(REPO_ROOT, "ragon-web-rs"))
WEB_BUILD_CACHE_DIR: Final[str] = str(Path("~/.cache/dreamference/ragon-web").expanduser())
WEB_BUILD_STAMP_NAME: Final[str] = "web-build-key"
WEB_BIN_NAMES: Final[tuple] = ("ragon-search", "ragon-fetch")

# The code index router, `ragon-code` (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §4.2): a crate of
# its own for the same reasons as the web commands, built the same way. The prompt tells the model
# to run it, so it is linked onto PATH beside the others.
CODE_CRATE_DIR: Final[str] = str(Path(REPO_ROOT, "ragon-code-rs"))
CODE_BUILD_CACHE_DIR: Final[str] = str(Path("~/.cache/dreamference/ragon-code-build").expanduser())
CODE_BUILD_STAMP_NAME: Final[str] = "code-build-key"
CODE_BIN_NAMES: Final[tuple] = ("ragon-code",)
CODE_PATH_LINK: Final[str] = str(Path("~/.local/bin/ragon-code").expanduser())

# The local file index, `ragon-docs` (specs/DREAMFERENCE_RAGON_LOCAL_INDEX.md §6): a crate of
# its own built the same way. It loads PDFium, ONNX Runtime and its embedding model at run time;
# `DocsIndexSetup` installs those beside it, pinned, since ragon-docs itself opens no socket. It
# runs its indexing in systemd scopes inside bwrap, so it is built on Linux only.
DOCS_CRATE_DIR: Final[str] = str(Path(REPO_ROOT, "ragon-docs-rs"))
DOCS_BUILD_CACHE_DIR: Final[str] = str(Path("~/.cache/dreamference/ragon-docs-build").expanduser())
DOCS_BUILD_STAMP_NAME: Final[str] = "docs-build-key"
DOCS_BIN_NAMES: Final[tuple] = ("ragon-docs",)
DOCS_PATH_LINK: Final[str] = str(Path("~/.local/bin/ragon-docs").expanduser())

# Windows (specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §16.1). Every executable carries `.exe`, and
# there are no `~/.local/bin` links: install.ps1 puts the install directory itself on the user's
# PATH. The sandbox's helpers are built with `ragon`, under the names Codex looks for beside its
# own executable (`windows-sandbox-rs/src/helper_materialization.rs`).
# The two spellings of the things compared below: `os.name` on Windows and
# `platform.system()` on macOS.
WINDOWS_OS_NAME: Final[str] = "nt"
WINDOWS_SYSTEM_NAME: Final[str] = "Windows"
DARWIN_SYSTEM_NAME: Final[str] = "Darwin"
WINDOWS_LONG_PATH_PREFIX: Final[str] = "\\\\?\\"
IS_WINDOWS: Final[bool] = os.name == WINDOWS_OS_NAME
EXE_SUFFIX: Final[str] = ".exe" if IS_WINDOWS else ""
WINDOWS_SANDBOX_PACKAGE: Final[str] = "codex-windows-sandbox"
WINDOWS_SANDBOX_HELPERS: Final[tuple] = ("codex-windows-sandbox-setup", "codex-command-runner")

# Code Mode runs its JavaScript in a separate host process that Codex looks for next to its own
# executable, so the two binaries are built and installed together.
CODE_MODE_HOST_NAME: Final[str] = "codex-code-mode-host"

# Ragon over Signal's bridge (`ragon-rs/signal/`, specs/DREAMFERENCE_RAGON_SIGNAL.md): the
# launcher links the crate for `ragon signal …`, and the crate's own small binary is what the
# bridge's system account runs, copied there by `ragon signal setup`. Built in the same Cargo run as
# `ragon` (the crate is a workspace member through the launcher's dependency), installed beside it
# and never linked onto PATH. Linux only: the bridge is a system unit.
SIGNAL_PACKAGE: Final[str] = "ragon-signal"
SIGNAL_BIN_NAME: Final[str] = "ragon-signal"
BUILDS_SIGNAL: Final[bool] = sys.platform.startswith("linux")

# The delegation plugin's server (`ragon-rs/delegate/`, specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md
# §14): the launcher links the crate for `ragon delegate …`, and the crate's own small binary runs
# the same commands for a machine whose installed `ragon` predates it. Built in the same Cargo run as
# `ragon` (a workspace member through the launcher's dependency), installed beside it and never
# linked onto PATH: the plugin's `.mcp.json` starts `ragon delegate mcp`. Linux only, like the bridge.
DELEGATE_PACKAGE: Final[str] = "ragon-delegate"
DELEGATE_BIN_NAME: Final[str] = "ragon-delegate"
BUILDS_DELEGATE: Final[bool] = sys.platform.startswith("linux")

# The node monitor (`ragon-rs/node-monitor/`, specs/DREAMFERENCE_MONITORING.md): a workspace member
# through the web crate's dependency, built in the same Cargo run as `ragon`, installed beside it and
# linked onto PATH, since `ragon-admin monitor`, the web status page and the public-web notices run
# `~/.local/bin/ragon-node-monitor`, and `ragon-node-monitor.service` runs the installed copy.
# Linux only: the unit is a systemd user unit.
MONITOR_PACKAGE: Final[str] = "ragon-node-monitor"
MONITOR_BIN_NAME: Final[str] = "ragon-node-monitor"
BUILDS_MONITOR: Final[bool] = sys.platform.startswith("linux")
MONITOR_PATH_LINK: Final[str] = str(Path.home() / ".local" / "bin" / "ragon-node-monitor")

# Scheduled automations' standalone runner (`ragon-rs/automations-runner/`,
# specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.1, §8 phase 3): invoked beside `ragon` by the
# scheduler in `ragon web` and `ragon automations serve`, never linked onto PATH. On every system.
AUTOMATIONS_RUNNER_PACKAGE: Final[str] = "ragon-automations-runner"
AUTOMATIONS_RUNNER_BIN_NAME: Final[str] = "ragon-automation-run-one"
BUILDS_AUTOMATIONS_RUNNER: Final[bool] = sys.platform.startswith(("linux", "darwin", "win32"))

# Scheduled automations' standalone CLI (`ragon-rs/automations-cli/`,
# specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.1, §6.3, §8 phase 6): dispatched beside `ragon` by
# `ragon automations <command>` and never linked onto PATH. Linux only until phase 12.
AUTOMATIONS_CLI_PACKAGE: Final[str] = "ragon-automations-cli"
AUTOMATIONS_CLI_BIN_NAME: Final[str] = "ragon-automations"
BUILDS_AUTOMATIONS_CLI: Final[bool] = sys.platform.startswith("linux")

# The program of the update rollback (`ragon-rs/update-rollback/`,
# specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md): a workspace member through the launcher's dependency,
# built in the same Cargo run as `ragon` and installed beside it, from where the set-up copies it to its
# fixed path. Never linked onto PATH.
RESCUE_PACKAGE: Final[str] = "ragon-update-rollback"
RESCUE_BIN_NAME: Final[str] = "ragon-rescue"
BUILDS_RESCUE: Final[bool] = sys.platform.startswith(("linux", "darwin", "win32"))

# The primary's watchdog (`ragon-rs/watchdog/`, specs/DREAMFERENCE_PRIMARY_WATCHDOG.md): a workspace
# member through the launcher's dependency, installed beside `ragon` and never linked onto PATH. Its own
# `install` puts root's copy in place, only while `[features] primary_watchdog` is on.
WATCHDOG_PACKAGE: Final[str] = "ragon-primary-watchdog"
WATCHDOG_BIN_NAME: Final[str] = "ragon-primary-watchdog"
BUILDS_WATCHDOG: Final[bool] = sys.platform.startswith(("linux", "darwin", "win32"))

# The exporter of telemetry to the admin's own collector (`ragon-rs/telemetry-export/`,
# specs/DREAMFERENCE_OBSERVABILITY.md O6): a workspace member through the launcher's dependency, built in
# the same Cargo run as `ragon` and installed beside it, from where the node's supervisor starts it. Never
# linked onto PATH. Mac and Windows only: on Linux nothing starts it.
EXPORT_PACKAGE: Final[str] = "ragon-telemetry-export"
EXPORT_BIN_NAME: Final[str] = "ragon-telemetry-export"
BUILDS_EXPORT: Final[bool] = sys.platform in ("darwin", "win32")

# The node's name-service client (`ragon-rs/names/`, specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md
# §13): built in the same Cargo run as `ragon`, installed beside it for
# `ragon-admin web public name claim|update|release` and never linked onto PATH.
NAME_PACKAGE: Final[str] = "ragon-names"
NAME_BIN_NAME: Final[str] = "ragon-name"
BUILDS_NAME: Final[bool] = sys.platform.startswith(("linux", "darwin", "win32"))

PROFILE_PACKAGE: Final[str] = "ragon-profile"
PROFILE_BIN_NAME: Final[str] = "ragon-profile"
BUILDS_PROFILE: Final[bool] = sys.platform.startswith(("linux", "darwin", "win32"))

# Upstream's release profile keeps line tables (`debug = "line-tables-only"`, `strip = false`) so
# its CI can archive symbols, and strips only when it packages. Built as-is, ragon-codex is 1.4 GB
# rather than ~315 MB -- and the runner reads the whole file on every launch to recover its system
# prompt. Overridden through Cargo's environment rather than a patch, so it touches no Codex source,
# and applied at compile time, which also spares generating debug info that would be thrown away.
RELEASE_PROFILE_OVERRIDES: Final[dict] = {
    "CARGO_PROFILE_RELEASE_DEBUG": "none",
    "CARGO_PROFILE_RELEASE_STRIP": "debuginfo",
}

# What a shell set up for the upstream tests may hold. Neither belongs in a release build: the one
# compiles the test-only code into the binaries, the other turns on the debug assertions.
TEST_ONLY_VARIABLES: Final[tuple[str, ...]] = (
    "RAGON_UPSTREAM_TESTS",
    "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS",
)

# A shared compile cache (docs/dev/codex-build.md#the-compile-cache): when `sccache` is on PATH,
# every cargo build here runs rustc through it, so a crate compiled once -- by any of the target
# directories on the machine, the Codex export's, a launcher test's, the standalone crates' -- is
# fetched rather than compiled again. Optional: a release install or a CI runner has none, and the
# build is then what it always was. `DREAMFERENCE_SCCACHE=0` turns it off; a `RUSTC_WRAPPER` the
# caller set is left as it is. The cache lives under `~/.cache/sccache`, capped at 40 GiB.
SCCACHE_SWITCH: Final[str] = "DREAMFERENCE_SCCACHE"
SCCACHE_OFF_VALUES: Final[frozenset] = frozenset({"0", "off", "false", "no"})
SCCACHE_CACHE_SIZE: Final[str] = "40G"
RUSTC_WRAPPER_VARIABLE: Final[str] = "RUSTC_WRAPPER"

# Records which source commit and patch set the installed binaries were built from.
BUILD_STAMP_NAME: Final[str] = "build-key"

# `ragon web` serves the Ragon UI from its own binary (specs/DREAMFERENCE_RAGON_ASK.md
# §4.1): `ragon-rs/web/build.rs` embeds the folder `RAGON_WEB_UI_DIST` names, which is `desktop/ui`'s
# Vite build. Without it `/` serves a placeholder page, so every build of `ragon` builds the UI
# first and refuses to go on without it. Its sources are part of the build key; its packages and
# output are not.
WEB_UI_DIR: Final[str] = str(Path(REPO_ROOT, "desktop", "ui"))
WEB_UI_DIST: Final[str] = str(Path(WEB_UI_DIR, "dist"))
WEB_UI_IGNORED: Final[frozenset] = frozenset({"node_modules", "dist"})

# Code Mode embeds V8. The `v8` crate's own build script downloads a prebuilt library from
# denoland/rusty_v8, but Codex builds V8 with pointer compression and the sandbox on, a flavour
# denoland does not publish for aarch64 Linux -- the download 404s. OpenAI publishes that flavour on
# its own releases, and the submodule carries a manifest of their checksums, which is what
# `.github/actions/setup-rusty-v8` in the submodule verifies against before a release build.
RUSTY_V8_RELEASE_URL: Final[str] = (
    "https://github.com/openai/codex/releases/download/rusty-v8-v{version}"
)
RUSTY_V8_PROFILE: Final[str] = "ptrcomp_sandbox_release"

# How long a download may wait for the next bytes before it gives up. A slow link still finishes;
# a server that stops sending no longer hangs the build.
DOWNLOAD_TIMEOUT_SECONDS: Final[float] = 60.0


def _say(text: str) -> None:
    """Writes one build progress line to stdout and shows it at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


class CodexBrandedBuilder:
    """Builds and installs the Ragon-branded Codex from the submodule plus the patch series."""

    @classmethod
    def executable_path(cls, home: Path | None = None) -> str:
        """Returns where the branded executable is installed.

        Args:
            home: The account's home directory, or None for this process's install.

        Returns:
            str: Absolute path to `ragon`, whether or not it has been built yet.
        """
        install_dir = Path(INSTALL_DIR) if home is None else home / INSTALL_SUBDIR
        return str(install_dir / "bin" / (BRANDED_EXECUTABLE_NAME + EXE_SUFFIX))

    @classmethod
    def has_source(cls) -> bool:
        """Tells a checkout from a release install.

        Originally a release install was treated as a stale build: `ragon-admin run` and
        `codex build` installed rustup and then died with FileNotFoundError on the missing
        `ragon-web-rs/` (measured in a scratch home).

        Returns:
            bool: True if the patch series and the launcher crate are beside the package, i.e.
            `ragon` can be built here.
        """
        return Path(CODEX_PATCH_DIR).is_dir() and Path(RAGON_CRATE_DIR).is_dir()

    @classmethod
    def is_wheel_only(cls) -> bool:
        """Tells a pip-only install from a release install: no checkout and no `ragon` binary.

        Returns:
            bool: True if there is no source beside the package and `ragon` is not installed.
        """
        return not cls.has_source() and not cls.binaries_installed((BRANDED_EXECUTABLE_NAME,))

    @classmethod
    def binaries_installed(cls, names: tuple) -> bool:
        """Checks that binaries are present in the install directory.

        Args:
            names (tuple): File names under `bin/`.

        Returns:
            bool: True if every one is an executable file.
        """
        return all(
            Path(path).is_file() and os.access(path, os.X_OK)
            for path in (str(Path(INSTALL_DIR, "bin", name + EXE_SUFFIX)) for name in names)
        )

    @classmethod
    def patches(cls) -> list[str]:
        """Lists the patch series in the order it is applied.

        Returns:
            List[str]: Absolute paths of the `.patch` files, sorted by their numeric prefix.
        """
        if not Path(CODEX_PATCH_DIR).is_dir():
            return []
        return [
            str(patch)
            for patch in sorted(Path(CODEX_PATCH_DIR).iterdir())
            if patch.name.endswith(".patch")
        ]

    @classmethod
    def source_commit(cls) -> str | None:
        """Resolves the commit the submodule is checked out at.

        Returns:
            Optional[str]: The full commit hash, or None if the submodule is not checked out.
        """
        result = subprocess.run(
            ["git", "-C", CODEX_SUBMODULE_DIR, "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode != 0 or not Path(CODEX_SUBMODULE_DIR, "codex-rs").is_dir():
            return None
        return result.stdout.strip()

    @classmethod
    def build_key(cls) -> str | None:
        """Identifies a build by its inputs.

        the source commit, the exact bytes of every patch, of the lockfile and of every launcher
        source file, and the profile overrides, since changing any of those changes the binary as
        surely as a patch does.

        Returns:
            Optional[str]: A short key, or None if the submodule is not checked out.
        """
        commit = cls.source_commit()
        if commit is None:
            return None
        digest = hashlib.sha256()
        digest.update(repr(sorted(RELEASE_PROFILE_OVERRIDES.items())).encode())
        digest.update(f"version={cls.ragon_version()}".encode())
        for patch in cls.patches():
            digest.update(Path(patch).name.encode())
            with Path(patch).open("rb") as handle:
                digest.update(handle.read())
        digest.update(Path(CODEX_LOCKFILE).read_bytes())
        digest.update(EXPERIMENTAL_PROTOCOL_EXPORT.read_bytes())
        digest.update(STABLE_PROTOCOL_EXPORT.read_bytes())
        for path in cls.launcher_files():
            digest.update(os.path.relpath(path, RAGON_CRATE_DIR).encode())
            with Path(path).open("rb") as handle:
                digest.update(handle.read())
        if Path(AUTOMATIONS_CONTRACT_DIR).is_dir():
            for path in cls.crate_files(AUTOMATIONS_CONTRACT_DIR):
                digest.update(
                    f"contracts/ragon-rs-automations/v1/{os.path.relpath(path, AUTOMATIONS_CONTRACT_DIR)}".encode()
                )
                with Path(path).open("rb") as handle:
                    digest.update(handle.read())
        # `ragon web` embeds the UI, so a change to it is a change to the binary.
        for path in cls.web_ui_files():
            digest.update(f"ui/{os.path.relpath(path, WEB_UI_DIR)}".encode())
            with Path(path).open("rb") as handle:
                digest.update(handle.read())
        return f"{commit[:12]}-{digest.hexdigest()[:12]}"

    @classmethod
    def web_ui_files(cls) -> list[str]:
        """Lists the Ragon UI's source files (`desktop/ui`), in a stable order.

        what `ragon web` embeds is built from these.

        Returns:
            List[str]: Absolute paths, without the npm packages or a previous build's output.
        """
        found: list[str] = []
        for root, dirs, files in os.walk(WEB_UI_DIR):
            dirs[:] = sorted(d for d in dirs if d not in WEB_UI_IGNORED)
            found.extend(str(Path(root, name)) for name in sorted(files))
        return found

    @classmethod
    def build_web_ui(cls) -> str | None:
        """Builds the Ragon UI that `ragon web` embeds.

        `npm ci` once, then the UI's own `npm run build` (a type check and Vite).

        Returns:
            Optional[str]: The build's folder, for `RAGON_WEB_UI_DIST`; None, having said why, when
                it could not be built.
        """
        if not Path(WEB_UI_DIR, "package.json").is_file():
            _say(f"❌ The Ragon UI's project is missing ({WEB_UI_DIR}); `ragon web` embeds it.")
            return None
        npm = shutil.which("npm")
        if npm is None:
            _say(
                "❌ npm is needed to build ragon: `ragon web` serves the Ragon UI from inside the binary."
            )
            _say("💡 Install Node.js 20 or later, then build again.")
            return None
        from dreamference.chat.desktop_runner import DesktopRunner

        environment = DesktopRunner._environment()
        # Again whenever the lock file changed since the last install (DesktopRunner.packages_current).
        if not DesktopRunner.packages_current(Path(WEB_UI_DIR)):
            _say("📦 Installing the Ragon UI's packages (desktop/ui)...")
            if (
                subprocess.call(
                    [npm, "ci", "--ignore-scripts", "--no-audit", "--no-fund"],
                    cwd=WEB_UI_DIR,
                    env=environment,
                )
                != 0
            ):
                _say("❌ npm ci failed in desktop/ui; see its output above.")
                return None
            DesktopRunner.mark_installed(Path(WEB_UI_DIR))
        _say("🔨 Building the Ragon UI for ragon web...")
        if subprocess.call([npm, "run", "build"], cwd=WEB_UI_DIR, env=environment) != 0:
            _say("❌ The Ragon UI did not build; see its output above.")
            return None
        if not Path(WEB_UI_DIST, "index.html").is_file():
            _say(f"❌ The UI's build wrote no index.html to {WEB_UI_DIST}.")
            return None
        return WEB_UI_DIST

    @classmethod
    def launcher_files(cls) -> list[str]:
        """Lists the launcher crate's source files, in a stable order.

        Returns:
            List[str]: Absolute paths under `ragon-rs/`, excluding any local build output.
        """
        return cls.crate_files(RAGON_CRATE_DIR)

    @classmethod
    def crate_files(cls, crate_dir: str) -> list[str]:
        """Lists a crate's source files, in a stable order.

        Args:
            crate_dir (str): The crate's directory.

        Returns:
            List[str]: Absolute paths under `crate_dir`, excluding any local build output.
        """
        found: list[str] = []
        for root, dirs, files in os.walk(crate_dir):
            dirs[:] = cls._keep_source_directories(dirs)
            found.extend(str(Path(root, name)) for name in sorted(files))
        return found

    @classmethod
    def is_current(cls) -> bool:
        """Checks that both binaries are installed and were built from the current inputs.

        Returns:
            bool: True if no rebuild is needed. Without a checkout, True if they are installed.
        """
        if not cls.has_source():
            return cls.binaries_installed((BRANDED_EXECUTABLE_NAME, CODE_MODE_HOST_NAME))
        key = cls.build_key()
        stamp = str(Path(INSTALL_DIR, BUILD_STAMP_NAME))
        if key is None or not Path(stamp).is_file():
            return False
        with Path(stamp).open() as handle:
            if handle.read().strip() != key:
                return False
        host = str(Path(INSTALL_DIR, "bin", CODE_MODE_HOST_NAME + EXE_SUFFIX))
        required = [cls.executable_path(), host]
        for built, name in (
            (BUILDS_SIGNAL, SIGNAL_BIN_NAME),
            (BUILDS_DELEGATE, DELEGATE_BIN_NAME),
            (BUILDS_MONITOR, MONITOR_BIN_NAME),
            (BUILDS_AUTOMATIONS_RUNNER, AUTOMATIONS_RUNNER_BIN_NAME + EXE_SUFFIX),
            (BUILDS_AUTOMATIONS_CLI, AUTOMATIONS_CLI_BIN_NAME),
            (BUILDS_RESCUE, RESCUE_BIN_NAME + EXE_SUFFIX),
            (BUILDS_WATCHDOG, WATCHDOG_BIN_NAME + EXE_SUFFIX),
            (BUILDS_EXPORT, EXPORT_BIN_NAME + EXE_SUFFIX),
            (BUILDS_NAME, NAME_BIN_NAME + EXE_SUFFIX),
            (BUILDS_PROFILE, PROFILE_BIN_NAME + EXE_SUFFIX),
        ):
            if built:
                required.append(str(Path(INSTALL_DIR, "bin", name)))
        return all(Path(path).is_file() and os.access(path, os.X_OK) for path in required)

    @classmethod
    def prepare_source(cls, source_dir: str) -> bool:
        """Export the pinned commit into `source_dir`.

        Adds the launcher crate, and applies the patch series to that copy.

        Args:
            source_dir (str): Scratch directory to create; any previous contents are removed.

        Returns:
            bool: True if the export succeeded and every patch applied cleanly.
        """
        commit = cls.source_commit()
        if commit is None:
            _say("❌ The codex submodule is not checked out.")
            _say("💡 Fetch it with: git submodule update --init codex")
            return False

        shutil.rmtree(cls._long_path(source_dir), ignore_errors=True)
        Path(source_dir).mkdir(parents=True)
        # `core.autocrlf=false`: a Windows runner converts text to CRLF on the way out of git
        # otherwise, and the LF patches then fail to apply.
        archive = subprocess.Popen(
            [
                "git",
                "-c",
                "core.autocrlf=false",
                "-C",
                CODEX_SUBMODULE_DIR,
                "archive",
                commit,
                "codex-rs",
            ],
            stdout=subprocess.PIPE,
        )
        archive_stream = archive.stdout
        if archive_stream is None:
            raise RuntimeError("git archive was started with a pipe but has no stdout")
        extracted = cls.extract_archive(archive_stream, source_dir)
        archive_stream.close()
        if archive.wait() != 0 or not extracted:
            _say(f"❌ Could not export codex {commit[:12]} from the submodule.")
            return False
        # Before the patches, because 0002 makes the CLI depend on it.
        # Plain copy, not copy2: Cargo decides freshness by comparing source mtimes with its last
        # build, so a file carrying its original, older mtime can be taken as already compiled even
        # though its content changed -- and the stale launcher gets linked in.
        shutil.copytree(
            RAGON_CRATE_DIR,
            str(Path(source_dir, RAGON_CRATE_DEST)),
            ignore=shutil.ignore_patterns("target"),
            copy_function=shutil.copy,
        )
        cls._drop_standalone_workspace_roots(source_dir)
        shutil.copy(CODEX_LOCKFILE, Path(source_dir) / "codex-rs" / "Cargo.lock")
        cls._export_automations_contract(source_dir)

        for patch in cls.patches():
            # Checked first so a patch that does not fit leaves nothing half-applied behind it.
            if cls.git_apply(source_dir, "--check", patch).returncode != 0:
                _say(f"❌ {Path(patch).name} does not apply to codex {commit[:12]}.")
                _say(
                    f"💡 The patches are written against {CODEX_RELEASE_TAG}; refresh them after a submodule bump."
                )
                return False
            cls.git_apply(source_dir, patch).check_returncode()
        # The release gate and Codex's own tests verify these against the patched Rust protocol.
        schema = Path(source_dir, "codex-rs", "app-server-protocol", "schema", "precomputed")
        schema.mkdir(parents=True, exist_ok=True)
        shutil.copy(EXPERIMENTAL_PROTOCOL_EXPORT, schema)
        shutil.copy(STABLE_PROTOCOL_EXPORT, schema)
        cls._include_exported_leaf_members(source_dir)
        return cls.stamp_version(
            str(Path(source_dir, "codex-rs", "Cargo.toml")), cls.ragon_version()
        )

    @classmethod
    def _include_exported_leaf_members(cls, source_dir: str) -> None:
        """List standalone `ragon-rs` binary crates in the exported workspace's `members`."""
        workspace_manifest = Path(source_dir, "codex-rs", "Cargo.toml")
        if not workspace_manifest.is_file():
            return
        manifest_text = workspace_manifest.read_text(encoding="utf-8")
        members_header = "members = [\n"
        if members_header not in manifest_text:
            return
        entries = [
            f'    "ragon/{crate}",\n'
            for crate in ("bridge-wait", "names", "profile")
            if Path(source_dir, RAGON_CRATE_DEST, crate, "Cargo.toml").is_file()
            and f'"ragon/{crate}"' not in manifest_text
        ]
        if entries:
            workspace_manifest.write_text(
                manifest_text.replace(members_header, members_header + "".join(entries), 1),
                encoding="utf-8",
            )

    @classmethod
    def _drop_standalone_workspace_roots(cls, source_dir: str) -> None:
        """Remove the empty `[workspace]` table of the crates that are path members in the export."""
        for crate in STANDALONE_WORKSPACE_CRATES:
            manifest = Path(source_dir, RAGON_CRATE_DEST, crate, "Cargo.toml")
            if not manifest.is_file():
                continue
            text = manifest.read_text(encoding="utf-8")
            stripped = re.sub(r"^\[workspace\][ \t]*\r?\n(?:[ \t]*\r?\n)?", "", text, flags=re.M)
            if stripped != text:
                manifest.write_text(stripped, encoding="utf-8", newline="")

    @classmethod
    def git_apply(cls, source_dir: str, *args: str) -> subprocess.CompletedProcess:
        """Runs `git apply` in an export, which is no repository of its own.

        Git looks for one above it: in a home directory that is a git work tree (dotfiles) it
        reads every `diff --git` path against that repository's top, skips them all and still
        exits 0. The ceiling keeps the search in the export, and an inherited `GIT_DIR` or
        `GIT_WORK_TREE` would outrank it.

        Args:
            source_dir (str): The export to patch.
            *args (str): `git apply`'s arguments.

        Returns:
            subprocess.CompletedProcess: The finished `git apply`.
        """
        env = {
            name: value
            for name, value in os.environ.items()
            if name not in ("GIT_DIR", "GIT_WORK_TREE")
        }
        env["GIT_CEILING_DIRECTORIES"] = str(Path(source_dir).resolve().parent)
        return subprocess.run(["git", "apply", *args], cwd=source_dir, env=env, check=False)

    @classmethod
    def ragon_version(cls) -> str:
        """The version `ragon` reports.

        the release being built (`RAGON_VERSION`, which the release workflow sets), else this
        package's own version.

        Returns:
            str: A version such as `0.9.0`.
        """
        from dreamference import __version__

        return os.environ.get("RAGON_VERSION") or __version__

    @staticmethod
    def cargo_version(version: str) -> str:
        """The version Cargo is given for a Ragon release version.

        Cargo takes semantic versions only. A patch release of a release (`0.9.8.1`) becomes
        `0.9.8+1`: Cargo does not order by build metadata, and the launcher shows the release's own
        number, `0.9.8.1`, wherever a version is printed (`update::shown_version`). A candidate
        of a patch release (`0.9.9.2-rc.1`) keeps its suffix as the pre-release
        (`0.9.9-rc.1+2`); a release build shows `RAGON_VERSION` itself. Every other version is
        returned unchanged.

        Args:
            version (str): The release version, such as `0.9.8` or `0.9.8.1`.

        Returns:
            str: The version for `[workspace.package]`.
        """
        match = re.fullmatch(r"(\d+\.\d+\.\d+)\.(\d+)(-[0-9A-Za-z.-]+)?", version)
        if not match:
            return version
        return f"{match.group(1)}{match.group(3) or ''}+{match.group(2)}"

    @classmethod
    def stamp_version(cls, manifest: str, version: str) -> bool:
        """Set the exported workspace's version.

        So that every place the binaries read `CARGO_PKG_VERSION` -- `--version`, the session header, the
        status card, `exec`'s banner, `doctor` -- reports Ragon's release rather than the upstream tag it
        was forked from. The export is edited, never the submodule, and no patch is needed.

        Args:
            manifest (str): The exported `codex-rs/Cargo.toml`.
            version (str): The version to stamp.

        A patch release's fourth number (`0.9.8.1`) is not a version Cargo accepts, so it is
        stamped as build metadata (`0.9.8+1`, see `cargo_version`).

        Returns:
            bool: True if the manifest's `[workspace.package]` version was set.
        """
        version = cls.cargo_version(version)
        if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?", version):
            _say(f"❌ {version!r} is not a version Cargo accepts (for example 0.9.0).")
            return False
        with Path(manifest).open() as handle:
            text = handle.read()
        section = re.search(
            r"^\[workspace\.package\]\n(?:(?!\[).*\n)*?version = \"[^\"]*\"", text, re.M
        )
        if section is None:
            _say(f"❌ No [workspace.package] version in {manifest}.")
            return False
        stamped = (
            section.group(0)[: section.group(0).rindex("version = ")] + f'version = "{version}"'
        )
        with Path(manifest).open("w") as handle:
            handle.write(text[: section.start()] + stamped + text[section.end() :])
        return True

    @classmethod
    def extract_archive(cls, stream, destination: str) -> bool:
        """Unpacks a `git archive` tar stream into `destination`.

        In Python rather than `tar`, because Windows' `tar` stops at the tree's one symbolic link
        (`codex-rs/vendor/bubblewrap/LICENSE`), which an unprivileged Windows account cannot
        create. Links are kept elsewhere and skipped on Windows, where nothing builds from them.

        Args:
            stream: The archive's bytes, as a readable binary stream.
            destination (str): The directory to unpack into.

        Returns:
            bool: True if the archive unpacked.
        """
        import tarfile

        try:
            with tarfile.open(fileobj=stream, mode="r|") as archive:
                for member in archive:
                    cls._extract_member(archive, member, destination)
        except (tarfile.TarError, OSError) as error:
            _say(f"❌ Could not unpack the exported source: {error}")
            return False
        return True

    @staticmethod
    def _long_path(path: str) -> str:
        r"""Adds the Win32 extended-length prefix when running on a Windows kernel.

        A network share keeps its own spelling behind the prefix: `UNC\server\share`.
        """
        if os.name != WINDOWS_OS_NAME or path.startswith(WINDOWS_LONG_PATH_PREFIX):
            return path
        full = str(Path(path).resolve())
        if full.startswith(WINDOWS_LONG_PATH_PREFIX):
            return full
        if full.startswith("\\\\"):
            return f"{WINDOWS_LONG_PATH_PREFIX}UNC\\{full[2:]}"
        return f"{WINDOWS_LONG_PATH_PREFIX}{full}"

    @staticmethod
    def _extract_member(archive, member, destination: str) -> None:
        """Unpacks one archive member into `destination`, skipping the links Windows cannot make.

        Args:
            archive: The open tar archive the member came from.
            member: The member to unpack.
            destination (str): The directory to unpack into.
        """
        if IS_WINDOWS and (member.issym() or member.islnk()):
            return
        archive.extract(member, CodexBrandedBuilder._long_path(destination), filter="fully_trusted")

    @classmethod
    def download(cls, url: str, path: str) -> None:
        """Downloads `url` to `path`, giving up on a server that stops sending.

        `urlretrieve` takes no timeout, and no default is set, so a stalled connection hung the
        build for good. The timeout bounds each read, not the whole download; a TimeoutError is an
        OSError, which the callers already report.

        Args:
            url (str): The file to fetch.
            path (str): Where to write it.
        """
        import urllib.request

        with (
            urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT_SECONDS) as response,
            Path(path).open("wb") as handle,
        ):
            shutil.copyfileobj(response, handle)

    @classmethod
    def host_target(cls) -> str:
        """Returns the Rust target triple of this machine, which is the one Codex is built for.

        Returns:
            str: For example `aarch64-unknown-linux-gnu` on GB10, `aarch64-pc-windows-msvc` on an
            RTX Spark laptop, `aarch64-apple-darwin` on an Apple silicon Mac (whose `uname -m` says
            `arm64`), `x86_64-apple-darwin` on an Intel one.
        """
        import platform

        system = platform.system()
        windows = system == WINDOWS_SYSTEM_NAME if system else IS_WINDOWS
        return cls.target_for(platform.machine(), windows, darwin=system == DARWIN_SYSTEM_NAME)

    @classmethod
    def target_for(cls, machine: str, windows: bool, darwin: bool = False) -> str:
        """The Rust target triple for a processor name as `platform.machine()` reports it.

        Args:
            machine (str): `aarch64` or `x86_64` on Linux; `ARM64` or `AMD64` on Windows.
            windows (bool): Whether the machine runs Windows.
            darwin (bool): Whether it runs macOS.

        Returns:
            str: The triple, e.g. `x86_64-pc-windows-msvc`.
        """
        arch = {"arm64": "aarch64", "amd64": "x86_64", "x64": "x86_64"}.get(
            machine.lower(), machine.lower()
        )
        if windows:
            return f"{arch}-pc-windows-msvc"
        return f"{arch}-apple-darwin" if darwin else f"{arch}-unknown-linux-gnu"

    @classmethod
    def v8_archive_name(cls, target: str) -> str:
        """The prebuilt V8's file name, as upstream's `setup-rusty-v8` action names it.

        Args:
            target (str): The Rust target triple.

        Returns:
            str: `rusty_v8_<profile>_<target>.lib.gz` on Windows, `librusty_v8_…a.gz` elsewhere.
        """
        if target.endswith("-pc-windows-msvc"):
            return f"rusty_v8_{RUSTY_V8_PROFILE}_{target}.lib.gz"
        return f"librusty_v8_{RUSTY_V8_PROFILE}_{target}.a.gz"

    @staticmethod
    def _trusted_v8_digest(manifest_text: str, checksums_name: str) -> str | None:
        """The digest the submodule's V8 manifest pins for a checksum file.

        Args:
            manifest_text (str): The manifest's `digest  name` lines.
            checksums_name (str): The per-target checksum file to look up.

        Returns:
            Optional[str]: The digest pinned for `checksums_name`, or None if it is not listed.
        """
        return {
            name: digest
            for digest, name in (
                line.split() for line in manifest_text.splitlines() if line.strip()
            )
        }.get(checksums_name)

    @classmethod
    def fetch_rusty_v8(cls, source_dir: str) -> dict | None:
        """Downloads OpenAI's prebuilt V8 for this target and verifies it against the pinned checksums.

        Trust runs in one direction: the per-target checksum file is checked against the manifest
        committed in the submodule, and the archive and its Rust bindings are then checked against
        that file. Nothing downloaded is used unverified, and verified files are kept, so later
        builds do not fetch them again.

        Args:
            source_dir (str): The exported tree, read for the `v8` version Codex pins.

        Returns:
            Optional[dict]: The `RUSTY_V8_ARCHIVE` and `RUSTY_V8_SRC_BINDING_PATH` variables for
                Cargo, or None if the files could not be fetched or failed verification.
        """
        import re

        with Path(source_dir, "codex-rs", "Cargo.toml").open() as handle:
            pinned = re.search(r'^v8 = "=([\d.]+)"', handle.read(), re.M)
        if pinned is None:
            _say("❌ Could not find the v8 version pinned in codex-rs/Cargo.toml.")
            return None
        version = pinned.group(1)
        target = cls.host_target()

        manifest = subprocess.run(
            [
                "git",
                "-C",
                CODEX_SUBMODULE_DIR,
                "show",
                f"HEAD:third_party/v8/rusty_v8_{version.replace('.', '_')}_release_manifests.sha256",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        checksums_name = f"rusty_v8_{RUSTY_V8_PROFILE}_{target}.sha256"
        trusted = cls._trusted_v8_digest(manifest.stdout, checksums_name)
        if manifest.returncode != 0 or trusted is None:
            _say(f"❌ The submodule pins no prebuilt V8 {version} for {target}.")
            return None

        v8_dir = str(Path(BUILD_CACHE_DIR, "rusty_v8", version))
        Path(v8_dir).mkdir(exist_ok=True, parents=True)
        base_url = RUSTY_V8_RELEASE_URL.format(version=version)

        def sha256(path: str) -> str:
            digest = hashlib.sha256()
            with Path(path).open("rb") as blob:
                for chunk in iter(lambda: blob.read(1 << 20), b""):
                    digest.update(chunk)
            return digest.hexdigest()

        def fetch(name: str, expected: str) -> str | None:
            path = str(Path(v8_dir, name))
            if Path(path).is_file() and sha256(path) == expected:
                return path
            _say(f"📥 Fetching {name}...")
            try:
                cls.download(f"{base_url}/{name}", path)
            except OSError as error:
                _say(f"❌ Could not download {name}: {error}")
                return None
            if sha256(path) != expected:
                Path(path).unlink()
                _say(f"❌ {name} does not match its pinned checksum; discarded.")
                return None
            return path

        checksums_path = fetch(checksums_name, trusted)
        if checksums_path is None:
            return None
        return cls._fetch_v8_files(checksums_path, target, fetch)

    @classmethod
    def _fetch_v8_files(cls, checksums_path: str, target: str, fetch) -> dict | None:
        """Fetches the V8 archive and bindings listed by a verified checksum file.

        Args:
            checksums_path (str): The verified per-target checksum file.
            target (str): The Rust target triple the files are for.
            fetch: A `fetch(name, expected) -> str | None` for this download.

        Returns:
            Optional[dict]: The `RUSTY_V8_ARCHIVE` and `RUSTY_V8_SRC_BINDING_PATH` variables for
                Cargo, or None if a listed file could not be fetched.
        """
        with Path(checksums_path).open() as handle:
            # Some of OpenAI's manifests are written with CRLF line endings.
            listed = {
                name.lstrip("*"): digest
                for digest, name in (
                    line.split()
                    for line in handle.read().replace("\r", "").splitlines()
                    if line.strip()
                )
            }
        checksums_name = Path(checksums_path).name
        archive_name = cls.v8_archive_name(target)
        binding_name = f"src_binding_{RUSTY_V8_PROFILE}_{target}.rs"
        if archive_name not in listed or binding_name not in listed:
            _say(f"❌ {checksums_name} does not list the V8 archive and bindings for {target}.")
            return None
        archive = fetch(archive_name, listed[archive_name])
        binding = fetch(binding_name, listed[binding_name])
        if archive is None or binding is None:
            return None
        return {"RUSTY_V8_ARCHIVE": archive, "RUSTY_V8_SRC_BINDING_PATH": binding}

    @classmethod
    def build(cls, force: bool = False) -> bool:
        """Builds the branded Codex and installs it, unless the installed copy is already current.

        Args:
            force (bool): Rebuild even if the installed binaries match the current inputs.

        Returns:
            bool: True if an up-to-date `ragon` and its web commands are installed afterwards.
        """
        if not cls.has_source():
            return cls._release_install_report()
        # First and independently: the web commands and the code index take seconds, and a stale
        # Codex must not keep them from updating, nor they it.
        web_ok = cls.build_web_tools(force=force)
        code_ok = cls.build_code_index(force=force)
        docs_ok = cls.build_docs_index(force=force)
        return cls._build_codex(force=force) and web_ok and code_ok and docs_ok

    @classmethod
    def _release_install_report(cls) -> bool:
        """What `build()` does where there is nothing to build from: says so, and refreshes the links.

        Returns:
            bool: True if the release's `ragon` is installed.
        """
        if cls.is_current():
            cls.link_onto_path()
            _say(
                f"✅ ragon is installed from a release ({cls.executable_path()}); there is no "
                "source here to build it from. `ragon update` installs a newer release."
            )
            return True
        _say("❌ ragon is not installed, and this is not a checkout, so it cannot be built here.")
        _say(
            "💡 Install the release's binaries with install.sh (see the README), or clone the "
            "repository and run `ragon-admin codex build` there."
        )
        return False

    @classmethod
    def _build_codex(cls, force: bool = False) -> bool:
        """Builds and installs the branded Codex unless the installed copy is already current.

        Args:
            force (bool): Rebuild even if the installed binaries match the current inputs.

        Returns:
            bool: True if an up-to-date `ragon` is installed afterwards.
        """
        if not force and cls.is_current():
            # Cheap and idempotent, so an install that predates a link still gets it.
            cls.link_onto_path()
            return True
        # Every build starts by wiping the shared source tree, so two at once destroy each other
        # mid-compile ("Could not locate working directory"). An exclusive lock makes a second
        # build wait, and the re-check after it lets that one finish at once if the first build
        # already produced what it needed.
        Path(BUILD_CACHE_DIR).mkdir(exist_ok=True, parents=True)
        with Path(BUILD_CACHE_DIR, ".build.lock").open("w") as lock:
            cls._lock_exclusive(lock)
            if not force and cls.is_current():
                return True
            return cls._build_locked()

    @classmethod
    def _lock_exclusive(cls, handle) -> None:
        """Takes an exclusive lock on an open file, waiting (and saying so) if another build holds it.

        Args:
            handle: The open lock file. The lock is released when it is closed.
        """
        if IS_WINDOWS:
            # By name: the module exists on Windows only, and type checking elsewhere cannot see it.
            import time

            cls._lock_windows(handle, time)
            return
        import fcntl

        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            _say("⏳ Another ragon build is running; waiting for it to finish...")
            fcntl.flock(handle, fcntl.LOCK_EX)

    @staticmethod
    def _lock_windows(handle, time) -> None:
        """Takes an exclusive lock on an open file with `msvcrt`, retrying while it is held.

        Args:
            handle: The open lock file. The lock is released when it is closed.
            time: The `time` module, for the wait between retries.
        """
        # By name: the module exists on Windows only, and type checking elsewhere cannot see it.
        msvcrt = importlib.import_module("msvcrt")
        waited = False
        while True:
            try:
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                return
            except OSError:
                if not waited:
                    _say("⏳ Another ragon build is running; waiting for it to finish...")
                    waited = True
                time.sleep(2)

    @classmethod
    def _build_locked(cls) -> bool:
        """The build itself; `build()` holds the lock around it.

        Returns:
            bool: True if an up-to-date `ragon` is installed afterwards.
        """
        # The toolchain version itself is pinned by codex-rs/rust-toolchain.toml; rustup fetches it
        # on the first cargo invocation, so only rustup has to exist beforehand.
        from dreamference.chat.desktop_installer import DesktopInstaller

        if not DesktopInstaller.install_rust():
            return False

        key = cls.build_key()
        source_dir = str(Path(BUILD_CACHE_DIR, "src"))
        if key is None or not cls.prepare_source(source_dir):
            return False

        rusty_v8 = cls.fetch_rusty_v8(source_dir)
        if rusty_v8 is None:
            return False
        web_ui = cls.build_web_ui()
        if web_ui is None:
            return False

        from dreamference.chat.desktop_runner import DesktopRunner

        environment = DesktopRunner._environment()
        environment.update(rusty_v8)
        environment["RAGON_WEB_UI_DIST"] = web_ui
        # The target directory as a flag, never as CARGO_TARGET_DIR: sccache hashes every CARGO_*
        # variable rustc sees, so the variable would key the cache on the folder and no other
        # target directory could reuse a crate (measured: 1 hit in 203 with it, 177 without).
        environment.pop("CARGO_TARGET_DIR", None)
        for name in TEST_ONLY_VARIABLES:
            environment.pop(name, None)
        environment.update(RELEASE_PROFILE_OVERRIDES)
        cached = cls.compiler_cache_environment(environment)
        environment.update(cached)
        # No --locked: the lock records the workspace crates at one version and stamp_version sets
        # another, so Cargo rewrites those entries. Every third-party version stays as
        # CODEX_LOCKFILE pins it, ragon-rs's crates included.
        command = [
            cls._cargo(environment),
            "build",
            "--release",
            "--target-dir",
            str(Path(BUILD_CACHE_DIR, "target")),
            "-p",
            "codex-cli",
            "--bin",
            CARGO_BIN_NAME,
            "-p",
            "codex-code-mode-host",
            "--bin",
            CODE_MODE_HOST_NAME,
        ]
        installed_names = [
            (CARGO_BIN_NAME, BRANDED_EXECUTABLE_NAME),
            (CODE_MODE_HOST_NAME, CODE_MODE_HOST_NAME),
        ]
        cls._add_extra_binaries(command, installed_names, environment)
        _say(
            f"🔨 Building ragon (upstream {CODEX_RELEASE_TAG}, {len(cls.patches())} patches){cls._through(cached)}..."
        )
        if (
            subprocess.call(command, cwd=str(Path(source_dir, "codex-rs")), env=environment) != 0
            or not cls._build_automations_runner(source_dir, environment, installed_names)
            or not cls._build_automations_cli(source_dir, environment, installed_names)
        ):
            _say("❌ The ragon build failed; see the cargo output above.")
            return False

        release_dir = str(Path(BUILD_CACHE_DIR, "target", "release"))
        bin_dir = str(Path(INSTALL_DIR, "bin"))
        Path(bin_dir).mkdir(exist_ok=True, parents=True)
        for built, installed in installed_names:
            # Copied to a temporary name and renamed over the old one, so a running session keeps
            # its binary and a new one never sees a half-written file.
            staging = str(Path(bin_dir, f".{installed}.new"))
            shutil.copy2(str(Path(release_dir, built + EXE_SUFFIX)), staging)
            Path(staging).replace(str(Path(bin_dir, installed + EXE_SUFFIX)))
        with Path(INSTALL_DIR, BUILD_STAMP_NAME).open("w") as handle:
            handle.write(f"{key}\n")

        cls.link_onto_path()
        _say(f"✅ Installed {cls.executable_path()}")
        return True

    @classmethod
    def _add_extra_binaries(
        cls,
        command: list[str],
        installed_names: list[tuple[str, str]],
        environment: dict,
    ) -> None:
        """Adds the binaries built beside `codex` and `codex-code-mode-host` to a cargo command.

        Args:
            command (list[str]): The cargo command, to which the extra packages are appended.
            installed_names (list[tuple[str, str]]): The (built, installed) names, to which the
                extra binaries are appended.
            environment (dict): The build environment, in case a target needs a variable set.
        """
        for built, package, name in (
            (BUILDS_SIGNAL, SIGNAL_PACKAGE, SIGNAL_BIN_NAME),
            (BUILDS_DELEGATE, DELEGATE_PACKAGE, DELEGATE_BIN_NAME),
            (BUILDS_MONITOR, MONITOR_PACKAGE, MONITOR_BIN_NAME),
            (BUILDS_RESCUE, RESCUE_PACKAGE, RESCUE_BIN_NAME),
            (BUILDS_WATCHDOG, WATCHDOG_PACKAGE, WATCHDOG_BIN_NAME),
            (BUILDS_EXPORT, EXPORT_PACKAGE, EXPORT_BIN_NAME),
            (BUILDS_NAME, NAME_PACKAGE, NAME_BIN_NAME),
            (BUILDS_PROFILE, PROFILE_PACKAGE, PROFILE_BIN_NAME),
        ):
            if built:
                command += ["-p", package, "--bin", name]
                installed_names.append((name, name))
        if IS_WINDOWS:
            command += ["-p", WINDOWS_SANDBOX_PACKAGE]
            for helper in WINDOWS_SANDBOX_HELPERS:
                command += ["--bin", helper]
                installed_names.append((helper, helper))
            if cls.host_target().startswith("x86_64"):
                # As upstream's Windows release job does for this target.
                environment["LIBSQLITE3_FLAGS"] = "SQLITE_DISABLE_INTRINSIC"

    @classmethod
    def _export_automations_contract(cls, source_dir: str) -> None:
        """Export the `ragon-rs-automations@1` contract and bind the runner crate to real P1."""
        workspace_manifest = Path(source_dir, "codex-rs", "Cargo.toml")
        if workspace_manifest.is_file():
            manifest_text = workspace_manifest.read_text(encoding="utf-8")
            exclude_line = (
                'exclude = ["ragon/automations", "ragon/automations-sched", '
                '"ragon/airgapped", "ragon/desk", "ragon/safegit"]\n'
            )
            if exclude_line not in manifest_text:
                manifest_text = manifest_text.replace(
                    "[workspace]\n", f"[workspace]\n{exclude_line}", 1
                )
                workspace_manifest.write_text(manifest_text, encoding="utf-8")
        if Path(AUTOMATIONS_CONTRACT_DIR).is_dir():
            shutil.copytree(
                AUTOMATIONS_CONTRACT_DIR,
                str(Path(source_dir, AUTOMATIONS_CONTRACT_DEST)),
                ignore=shutil.ignore_patterns("target"),
                copy_function=shutil.copy,
            )
        for crate_name in ("automations-runner", "automations-cli"):
            crate_dir = Path(source_dir, RAGON_CRATE_DEST, crate_name)
            if crate_dir.is_dir():
                shutil.copy(CODEX_LOCKFILE, crate_dir / "Cargo.lock")
                cargo_cfg = crate_dir / ".cargo" / "config.toml"
                cargo_cfg.parent.mkdir(exist_ok=True, parents=True)
                cargo_cfg.write_text(
                    "[env]\n"
                    f'AGREED_INTERFACE = "{AUTOMATIONS_CONTRACT_ID}"\n'
                    'AGREED_INTERFACE_IMPL = "real"\n'
                    'RAGON_AUTOMATIONS_REAL_SRC = { value = "../automations/src", relative = true }\n',
                    encoding="utf-8",
                )

    @classmethod
    def _build_automations_runner(
        cls,
        source_dir: str,
        environment: dict,
        installed_names: list[tuple[str, str]],
    ) -> bool:
        """Build `ragon-automation-run-one` against real P1 in the exported tree."""
        if not BUILDS_AUTOMATIONS_RUNNER:
            return True
        return cls._build_automations_sibling(
            source_dir,
            environment,
            installed_names,
            crate_subdir="automations-runner",
            bin_name=AUTOMATIONS_RUNNER_BIN_NAME,
        )

    @classmethod
    def _build_automations_cli(
        cls,
        source_dir: str,
        environment: dict,
        installed_names: list[tuple[str, str]],
    ) -> bool:
        """Build `ragon-automations` against real P1 in the exported tree on Linux."""
        if not BUILDS_AUTOMATIONS_CLI or IS_WINDOWS:
            return True
        return cls._build_automations_sibling(
            source_dir,
            environment,
            installed_names,
            crate_subdir="automations-cli",
            bin_name=AUTOMATIONS_CLI_BIN_NAME,
        )

    @classmethod
    def _build_automations_sibling(
        cls,
        source_dir: str,
        environment: dict,
        installed_names: list[tuple[str, str]],
        *,
        crate_subdir: str,
        bin_name: str,
    ) -> bool:
        sibling_env = {
            **environment,
            "AGREED_INTERFACE": AUTOMATIONS_CONTRACT_ID,
            "AGREED_INTERFACE_IMPL": "real",
            "RAGON_AUTOMATIONS_REAL_SRC": str(
                Path(source_dir, RAGON_CRATE_DEST, "automations", "src")
            ),
        }
        sibling_command = [
            cls._cargo(environment),
            "build",
            "--release",
            "--manifest-path",
            str(Path(source_dir, RAGON_CRATE_DEST, crate_subdir, "Cargo.toml")),
            "--target-dir",
            str(Path(BUILD_CACHE_DIR, "target")),
            "--bin",
            bin_name,
        ]
        if (
            subprocess.call(sibling_command, cwd=str(Path(source_dir, "codex-rs")), env=sibling_env)
            != 0
        ):
            return False
        installed_names.append((bin_name, bin_name))
        return True

    @classmethod
    def compiler_cache_environment(cls, environment: dict) -> dict:
        """The variables that put sccache in front of rustc for a cargo build, or none.

        Args:
            environment (dict): The environment the build runs with (its PATH finds sccache).

        Returns:
            dict: `RUSTC_WRAPPER` and sccache's settings to add, or an empty dict when sccache is
            absent, switched off with `DREAMFERENCE_SCCACHE=0`, its server cannot start, or the
            caller set `RUSTC_WRAPPER` already.
        """
        if environment.get(SCCACHE_SWITCH, "").strip().lower() in SCCACHE_OFF_VALUES:
            return {}
        if RUSTC_WRAPPER_VARIABLE in environment:
            return {}
        sccache = shutil.which("sccache", path=environment.get("PATH"))
        if sccache is None:
            return {}
        added = {
            RUSTC_WRAPPER_VARIABLE: sccache,
            # Read when the server starts: the first build of a session sets the cap for all.
            "SCCACHE_DIR": environment.get("SCCACHE_DIR")
            or str(Path.home() / ".cache" / "sccache"),
            "SCCACHE_CACHE_SIZE": environment.get("SCCACHE_CACHE_SIZE") or SCCACHE_CACHE_SIZE,
            # A server that goes away mid-build costs a cache miss, not the build.
            "SCCACHE_IGNORE_SERVER_IO_ERROR": "1",
            # sccache cannot cache an incremental compile; release builds are not incremental
            # anyway, test builds of the workspace crates are.
            "CARGO_INCREMENTAL": "0",
        }
        # A server that cannot start (a sandbox with no loopback, say) means a build without it; the
        # build's own line says which it is.
        return added if cls.sccache_server_ready(sccache, {**environment, **added}) else {}

    @classmethod
    def _through(cls, cached: dict) -> str:
        """What a build line adds about the compile cache.

        Args:
            cached (dict): What `compiler_cache_environment` returned.

        Returns:
            str: " through sccache" when it is on, else nothing.
        """
        return " through sccache" if cached else ""

    @classmethod
    def sccache_server_ready(cls, sccache: str, environment: dict) -> bool:
        """Starts sccache's local server, or finds it running.

        Args:
            sccache (str): The sccache executable.
            environment (dict): The environment the server starts with.

        Returns:
            bool: True if the server answers.
        """
        try:
            # --show-stats connects to the server, starting it if none runs (--start-server fails
            # when one already does).
            result = subprocess.run(
                [sccache, "--show-stats"],
                env=environment,
                capture_output=True,
                timeout=60,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired):
            return False
        return result.returncode == 0

    @classmethod
    def crate_key(cls, crate_dir: str) -> str:
        """Identifies a standalone crate's build by the exact bytes of its source files.

        Args:
            crate_dir (str): The crate's directory.

        Returns:
            str: A short key.
        """
        digest = hashlib.sha256()
        files = cls.crate_files(crate_dir)
        for dependency in cls.path_dependencies(crate_dir):
            files.extend(cls.crate_files(dependency))
        for path in files:
            digest.update(os.path.relpath(path, crate_dir).encode())
            with Path(path).open("rb") as handle:
                digest.update(handle.read())
        return digest.hexdigest()[:12]

    @classmethod
    def path_dependencies(cls, crate_dir: str) -> list[str]:
        """Lists the crates a crate takes by `path =`, and theirs, so that its key covers their source.

        Args:
            crate_dir (str): The crate's directory.

        Returns:
            list[str]: The existing dependency directories, normalized and in a stable order;
            empty when `Cargo.toml` is missing or not TOML.
        """
        root = Path(os.path.normpath(crate_dir))
        found: set[Path] = set()
        pending = [root]
        while pending:
            current = pending.pop()
            for relative in cls.manifest_paths(current / "Cargo.toml"):
                dependency = Path(os.path.normpath(current / relative))
                if dependency.is_dir() and dependency not in found and dependency != root:
                    found.add(dependency)
                    pending.append(dependency)
        return sorted(str(dependency) for dependency in found)

    @classmethod
    def manifest_paths(cls, manifest_path: Path) -> list[str]:
        """The `path =` of every dependency a `Cargo.toml` names, for any target.

        Args:
            manifest_path (Path): The manifest.

        Returns:
            list[str]: The paths as written; empty when the file is missing or not TOML.
        """
        try:
            manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
            return []
        sections = [manifest, *manifest.get("target", {}).values()]
        tables = [
            section.get(key, {})
            for section in sections
            for key in ("dependencies", "build-dependencies")
        ]
        return [
            spec["path"]
            for table in tables
            for spec in table.values()
            if isinstance(spec, dict) and isinstance(spec.get("path"), str)
        ]

    @classmethod
    def crate_is_current(cls, crate_dir: str, stamp_name: str, bin_names: tuple) -> bool:
        """Checks that a standalone crate's binaries are installed and built from its current source.

        Args:
            crate_dir (str): The crate's directory.
            stamp_name (str): The stamp file under the install directory that records its key.
            bin_names (tuple): The binaries it installs.

        Returns:
            bool: True if no rebuild is needed. Without the crate's source, True if they are
            installed.
        """
        if not Path(crate_dir).is_dir():
            return cls.binaries_installed(bin_names)
        stamp = str(Path(INSTALL_DIR, stamp_name))
        if not Path(stamp).is_file():
            return False
        with Path(stamp).open() as handle:
            if handle.read().strip() != cls.crate_key(crate_dir):
                return False
        return cls.binaries_installed(bin_names)

    @classmethod
    def build_crate(
        cls, crate_dir: str, cache_dir: str, stamp_name: str, bin_names: tuple, force: bool = False
    ) -> bool:
        """Builds a standalone crate of Ragon's commands and installs its binaries beside `ragon`.

        Unlike the Codex build this compiles the crate in place, with `--locked` against its own
        committed lockfile, into its own target directory: it is Dreamference's source, not an
        export, and sharing Codex's target directory would make each rebuild wait on Codex's lock.

        Args:
            crate_dir (str): The crate's directory.
            cache_dir (str): Where its Cargo target directory lives.
            stamp_name (str): The stamp file under the install directory that records its key.
            bin_names (tuple): The binaries to install.
            force (bool): Rebuild even if the installed binaries match the source.

        Returns:
            bool: True if its current binaries are installed afterwards.
        """
        if not force and cls.crate_is_current(crate_dir, stamp_name, bin_names):
            cls.link_onto_path()
            return True
        from dreamference.chat.desktop_installer import DesktopInstaller

        if not DesktopInstaller.install_rust():
            return False
        from dreamference.chat.desktop_runner import DesktopRunner

        environment = DesktopRunner._environment()
        # A flag rather than CARGO_TARGET_DIR, which would key sccache's cache on the folder.
        environment.pop("CARGO_TARGET_DIR", None)
        for name in TEST_ONLY_VARIABLES:
            environment.pop(name, None)
        cached = cls.compiler_cache_environment(environment)
        environment.update(cached)
        command = [
            cls._cargo(environment),
            "build",
            "--release",
            "--locked",
            "--target-dir",
            str(Path(cache_dir, "target")),
        ]
        for name in bin_names:
            command += ["--bin", name]
        # Keyed before the build, as the Codex build is: an edit made while cargo runs is not in
        # this binary, so it must leave the crate stale.
        key = cls.crate_key(crate_dir)
        _say(f"🔨 Building {', '.join(bin_names)}{cls._through(cached)}...")
        if subprocess.call(command, cwd=crate_dir, env=environment) != 0:
            _say(f"❌ The {Path(crate_dir).name} build failed; see the cargo output above.")
            return False
        bin_dir = str(Path(INSTALL_DIR, "bin"))
        Path(bin_dir).mkdir(exist_ok=True, parents=True)
        for name in bin_names:
            # Renamed over the old file, so a command running now keeps its binary. The staging
            # name is this install's own: crate builds run outside the Codex build's lock.
            fd, staging = tempfile.mkstemp(dir=bin_dir, prefix=f".{name}.", suffix=".new")
            os.close(fd)
            try:
                shutil.copy2(str(Path(cache_dir, "target", "release", name + EXE_SUFFIX)), staging)
                Path(staging).replace(str(Path(bin_dir, name + EXE_SUFFIX)))
            except BaseException:
                # A name of this install's own: left behind, it would stay there for good.
                Path(staging).unlink(missing_ok=True)
                raise
        with Path(INSTALL_DIR, stamp_name).open("w") as handle:
            handle.write(f"{key}\n")
        cls.link_onto_path()
        _say(f"✅ Installed {', '.join(bin_names)} in {bin_dir}")
        return True

    @classmethod
    def web_tools_are_current(cls) -> bool:
        """Checks that `ragon-search` and `ragon-fetch` are installed and built from current source.

        Returns:
            bool: True if no rebuild is needed.
        """
        return cls.crate_is_current(WEB_CRATE_DIR, WEB_BUILD_STAMP_NAME, WEB_BIN_NAMES)

    @classmethod
    def _cargo(cls, environment: dict) -> str:
        """Finds `cargo` on the PATH the build runs with.

        Windows looks a bare name up on this process's PATH, not the child's, so a rustup
        installed during this run would not be found.

        Args:
            environment (dict): The build's environment.

        Returns:
            str: Its full path, or `cargo` where that PATH has none.
        """
        return shutil.which("cargo", path=environment.get("PATH")) or "cargo"

    @classmethod
    def indexes_are_current(cls) -> bool:
        """Checks that `ragon-code` and, on Linux, `ragon-docs` are built from current source.

        Returns:
            bool: True if no rebuild is needed; always True where there is no source to build.
        """
        if not cls.has_source():
            return True
        if not cls.crate_is_current(CODE_CRATE_DIR, CODE_BUILD_STAMP_NAME, CODE_BIN_NAMES):
            return False
        return not sys.platform.startswith("linux") or cls.crate_is_current(
            DOCS_CRATE_DIR, DOCS_BUILD_STAMP_NAME, DOCS_BIN_NAMES
        )

    @classmethod
    def build_web_tools(cls, force: bool = False) -> bool:
        """Builds `ragon-search` and `ragon-fetch` from `ragon-web-rs/` unless they are current.

        Args:
            force (bool): Rebuild even if the installed binaries match the source.

        Returns:
            bool: True if both are installed and current afterwards.
        """
        return cls.build_crate(
            WEB_CRATE_DIR, WEB_BUILD_CACHE_DIR, WEB_BUILD_STAMP_NAME, WEB_BIN_NAMES, force=force
        )

    @classmethod
    def build_code_index(cls, force: bool = False) -> bool:
        """Builds `ragon-code` from `ragon-code-rs/` unless it is current.

        Args:
            force (bool): Rebuild even if the installed binary matches the source.

        Returns:
            bool: True if it is installed and current afterwards.
        """
        return cls.build_crate(
            CODE_CRATE_DIR, CODE_BUILD_CACHE_DIR, CODE_BUILD_STAMP_NAME, CODE_BIN_NAMES, force=force
        )

    @classmethod
    def build_docs_index(cls, force: bool = False) -> bool:
        """Build `ragon-docs` from `ragon-docs-rs/` unless it is current.

        Then install what it loads at run time (PDFium, ONNX Runtime, the embedding model) if any of it
        is missing.

        Linux only: elsewhere there is nothing to build and this succeeds.

        Args:
            force (bool): Rebuild even if the installed binary matches the source.

        Returns:
            bool: True if it is installed and current afterwards. A failed download of the run-time
            files does not fail the build: `ragon-docs` then says indexing waits for them.
        """
        if not sys.platform.startswith("linux"):
            return True
        built = cls.build_crate(
            DOCS_CRATE_DIR, DOCS_BUILD_CACHE_DIR, DOCS_BUILD_STAMP_NAME, DOCS_BIN_NAMES, force=force
        )
        if built:
            from dreamference.runner.docs_index_setup import DocsIndexSetup

            if not DocsIndexSetup.install():
                _say(
                    "💡 `ragon-admin docs setup` retries the download; until then ragon-docs indexes nothing."
                )
        return built

    @classmethod
    def console_script_path(cls, name: str) -> str | None:
        """Returns a console script of the Python environment running this code, if it has one.

        Args:
            name (str): The script's name, e.g. `ragon-admin`.

        Returns:
            Optional[str]: Absolute path of the console script beside this interpreter, or None.
        """
        candidate = str(Path(sys.executable).absolute().parent / (name + EXE_SUFFIX))
        return candidate if Path(candidate).is_file() and os.access(candidate, os.X_OK) else None

    @classmethod
    def link_onto_path(cls) -> None:
        """Point `~/.local/bin`'s `ragon` and friends at their executables.

        `~/.local/bin` gets `ragon`, `ragon-admin`, `ragon-search`, `ragon-fetch`, `ragon-code` and
        `ragon-docs`, so that `ragon` works from any shell and the model can run the web and mail
        commands its prompt names from the shell `ragon` gives it. A command is linked only once
        its binary is installed, so a link never dangles. Nothing on Windows, where the install
        directory itself is on PATH.
        """
        if IS_WINDOWS:
            return
        if Path(cls.executable_path()).is_file():
            cls._link(cls.executable_path(), PATH_LINK)
        script = cls.console_script_path("ragon-admin")
        if script:
            cls._link(script, ADMIN_PATH_LINK)
        for name, link in (
            ("ragon-search", SEARCH_PATH_LINK),
            ("ragon-fetch", FETCH_PATH_LINK),
            ("ragon-code", CODE_PATH_LINK),
            ("ragon-docs", DOCS_PATH_LINK),
            (DELEGATE_BIN_NAME, DELEGATE_PATH_LINK),
            (MONITOR_BIN_NAME, MONITOR_PATH_LINK),
        ):
            binary = str(Path(INSTALL_DIR, "bin", name))
            if os.access(binary, os.X_OK):
                cls._link(binary, link)

    @classmethod
    def _link(cls, target: str, link: str) -> None:
        """Makes `link` a symlink to `target`.

        Only a missing file or an existing symlink is replaced; a real file of that name belongs to
        something else and is reported instead of overwritten.

        Args:
            target (str): What the link points at.
            link (str): Path of the link.
        """
        Path(link).parent.mkdir(exist_ok=True, parents=True)
        if os.path.lexists(link) and not Path(link).is_symlink():
            _say(f"⚠️ {link} exists and is not a link; leaving it. Run {target} directly.")
            return
        # This process's own staging name: linking runs outside the build lock, and a shared name
        # lets two processes remove or rename each other's link.
        staging = f"{link}.{os.getpid()}.new"
        if os.path.lexists(staging):
            Path(staging).unlink()
        Path(staging).symlink_to(target)
        Path(staging).replace(link)

    @staticmethod
    def _keep_source_directories(dirs: list[str]) -> list[str]:
        """The subdirectories that hold a crate's source: sorted, without any local build output.

        Args:
            dirs (list[str]): The subdirectory names `os.walk` is about to descend into.

        Returns:
            list[str]: The sorted names to descend into, without a local build's output.
        """
        return sorted(d for d in dirs if d not in IGNORED_CRATE_DIRS)
