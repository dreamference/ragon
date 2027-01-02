"""Codex Test Runner for Dreamference.

This module provides the CodexTestRunner class, which runs Codex's own Rust test suite against the
tree `ragon` is built from: the pinned `codex/` submodule exported with `git archive`, the launcher
crate copied in and the patch series applied, exactly as `CodexBrandedBuilder` prepares it. The
submodule is never touched; the export and its build output live in the builder's cache, beside
(not inside) the directories the product build uses, so a test run never invalidates a build.

Not every Codex test applies to Ragon. Ragon renames Codex, hides OpenAI's account, cloud, voice
and feedback features, switches analytics off and keeps the model on this machine, so a test that
checks one of those upstream behaviours fails by design. `codex-tests/ragon-skips.toml` lists each
such test with the reason, and this runner leaves them out; everything else is expected to pass.

Renaming is the exception that is not skipped. Patch 0001 renames Codex on screen, so ~130 TUI
tests whose expected text says "OpenAI Codex" or "Ask Codex to do anything" fail on it, and they
are the tests that guard layout, wrapping and every popup. Instead of losing them, the test export
gets Ragon's expectations before it is built: `codex-tests/snapshots/` holds Ragon's accepted
versions of upstream's `.snap` files, copied over the originals, and `codex-tests/patches/` holds
test-only diffs for expectations written in Rust (inline snapshots, `contains` checks). Neither
reaches the build `ragon` comes from. `--accept-snapshots` regenerates the first after a Codex
bump and accepts a new snapshot only if it differs from upstream's by the name alone.
The command popup's macOS and Windows snapshots differ by more (Ragon hides and adds slash
commands); those were read and copied here by hand.
"""

import contextlib
import hashlib
import json
import os
import pathlib
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
import uuid
from typing import Final

from dreamference.chat.desktop_installer import DesktopInstaller
from dreamference.chat.desktop_runner import DesktopRunner
from dreamference.node.service_key import ServiceKey
from dreamference.runner.codex_branded_builder import (
    BUILD_CACHE_DIR,
    REPO_ROOT,
    CodexBrandedBuilder,
)
from dreamference.runner.codex_installer import ADAPTER_ENV
from dreamference.runner.codex_windows_sandbox_tests import CodexWindowsSandboxTests

# The skip list: which Codex tests Ragon does not run, and why.
SKIP_FILE: Final[str] = str(pathlib.Path(REPO_ROOT, "codex-tests", "ragon-skips.toml"))

# Ragon's expectations for tests that check the on-screen name (see the module docstring).
SNAPSHOT_OVERLAY_DIR: Final[str] = str(pathlib.Path(REPO_ROOT, "codex-tests", "snapshots"))
TEST_PATCHES_DIR: Final[str] = str(pathlib.Path(REPO_ROOT, "codex-tests", "patches"))

# What patch 0001 puts on screen in place of upstream's names. A snapshot is accepted only if it
# equals upstream's once both are reduced by these (and by the padding the shorter name leaves).
UPSTREAM_NAMES: Final[tuple] = ("OpenAI Codex", "Codex")
RAGON_NAME: Final[str] = "Ragon"

# The export and its Cargo output, kept apart from the product build's `src/` and `target/`.
TEST_SOURCE_DIR: Final[str] = str(pathlib.Path(BUILD_CACHE_DIR, "test-src"))
TEST_TARGET_DIR: Final[str] = str(pathlib.Path(BUILD_CACHE_DIR, "test-target"))
# The HOME the tests see, emptied before each run: Codex's tests read `~/.codex`, `~/.config` and
# git's global config, and must see neither the user's nor Ragon's.
TEST_HOME_DIR: Final[str] = str(pathlib.Path(BUILD_CACHE_DIR, "test-home"))
TOOLS_DIR: Final[str] = str(pathlib.Path(BUILD_CACHE_DIR, "tools"))

# The launcher crate, copied into the export by CodexBrandedBuilder.
LAUNCHER_PACKAGE: Final[str] = "ragon-launcher"

# Upstream's own test profile: the test profile at opt-level 0, which its CI uses to keep test
# binaries small. 20,000 tests across ~280 binaries.
CARGO_PROFILE: Final[str] = "ci-test"
LINUX_ARM64: Final[tuple[str, str]] = ("linux", "aarch64")

# The nextest release upstream's CI installs (`.github/workflows/rust-ci-full-nextest-platform.yml`),
# pinned by the checksum its release publishes.
NEXTEST_VERSION: Final[str] = "0.9.103"
CARGO_TARGET_DIR_NAME: Final[str] = "target"
TEST_TARGET_KIND: Final[str] = "test"
NEXTEST_FILTER_FLAG: Final[str] = "-E"
CARGO_BUILD_SUBCOMMAND: Final[str] = "build"
SCOPE_UNIT_FLAG: Final[str] = "--unit="
OUT_OF_MEMORY_RESULT: Final[str] = "oom-kill"
NEXTEST_URL: Final[str] = (
    "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-{version}/"
    "cargo-nextest-{version}-{target}.tar.gz"
)
NEXTEST_SHA256: Final[dict] = {
    "aarch64-unknown-linux-gnu": "caf1cbf376a485a30795d08dad21f1d9d2baddc6c102d24b60432e7ae7d9d7a4",
    "x86_64-unknown-linux-gnu": "b6b5daad02ddef2d0e1f1114c4cd708f2960fd421a415693f995cef3bef90036",
    "aarch64-pc-windows-msvc": "ed0eeef585f0ae55c3f367272dcf99cb14dd1d8ed97c0703fbce7553b0902293",
    "x86_64-pc-windows-msvc": "2f84a1cedcab0126b5889997e292e8c8de973d5997245c91fd455b1fdbdc737c",
    # One archive for both kinds of Mac.
    "universal-apple-darwin": "43c77af3ed69c4f404efc55105fdb9d31ac448595780ce08d0f4fe29d7a3b038",
}

# A closed local port. The launcher steps aside under RAGON_UPSTREAM_TESTS, so no test should look
# for a model server at all; this makes one that does fail here rather than reach the server
# running on this machine.
CLOSED_MODEL_HOST: Final[str] = "http://127.0.0.1:9"
# What sshd sets for a login: how the run was started is nothing a test should see.
SSH_LOGIN_ENVS: Final[tuple[str, ...]] = ("SSH_CLIENT", "SSH2_CLIENT", "SSH_CONNECTION", "SSH_TTY")
# What a Codex session sets for its commands. The sandbox and network tests return early, as
# passed, when they inherit either.
SEATBELT_ENV: Final[str] = "CODEX_SANDBOX"
SEATBELT: Final[str] = "seatbelt"
SANDBOX_ENVS: Final[tuple[str, ...]] = (SEATBELT_ENV, "CODEX_SANDBOX_NETWORK_DISABLED")

# Memory the whole run may use. Test binaries link at up to ~4 GB each and eight tests run at once,
# beside a resident model; the cap turns the worst case into an OOM kill of the run, not the host.
DEFAULT_MEMORY_MAX: Final[str] = "24G"

# Files that make a directory a project root to Codex. Found in /tmp itself, left by
# a test run, after which a skills test saw /tmp as the project above its own temporary directory
# and failed: every test temp directory is below it.
PROJECT_MARKERS: Final[tuple] = (".git", ".agents", ".codex")

# Disk the test build needs, in GiB, measured with the debug-free profile below. A run refuses to
# start without it, less what an earlier run's target directory already holds: it is all output
# that Cargo reuses or replaces.
TEST_BUILD_DISK_GIB: Final[int] = 40
DEFAULT_BUILD_JOBS: Final[int] = 6
DEFAULT_TEST_THREADS: Final[int] = 8
# The temporary root upstream's tests are written for (see `make_temp_dir`).
UPSTREAM_TEMP_ROOT: Final[str] = "/tmp"
# The temporary folder launchd gives every login on a Mac.
MAC_TEMP_ROOT: Final[re.Pattern] = re.compile(r"(/private)?/var/folders/[^/]+/[^/]+/T/?")
MAC_TARGET_SUFFIX: Final[str] = "-apple-darwin"
WINDOWS: Final[str] = "win32"


def _say(message: str) -> None:
    """Write one line of user output to stdout.

    Args:
        message: The text to show; a newline is appended.
    """
    sys.stdout.write(f"{message}\n")


class CodexTestRunner:
    """Runs Codex's test suite on Ragon's patched tree, minus the tests that do not apply to it."""

    @staticmethod
    def _validate_skip_entry(path: str, kind: str, entry: dict, keys: tuple[str, ...]) -> None:
        """Raise ValueError when a skip-list entry lacks a required key or reason."""
        for key in (*keys, "reason"):
            if not str(entry.get(key, "")).strip():
                raise ValueError(f"{path}: a [[{kind}]] entry has no {key}: {entry}")

    @classmethod
    def load_skips(cls, path: str = SKIP_FILE) -> dict:
        """Reads the skip list.

        Args:
            path (str): The TOML file to read.

        Returns:
            dict: `package`, `target` and `test` lists, each entry carrying its `reason`.

        Raises:
            ValueError: If an entry lacks its key or its reason, so no test is skipped silently.
        """
        with pathlib.Path(path).open("rb") as handle:
            data = tomllib.load(handle)
        required = {"package": ("name",), "target": ("package", "test"), "test": ("filter",)}
        skips = {}
        for kind, keys in required.items():
            entries = data.get(kind, [])
            for entry in entries:
                cls._validate_skip_entry(path, kind, entry, keys)
            skips[kind] = entries
        return skips

    @classmethod
    def filterset(cls, skips: dict, user_filter: str | None = None) -> str | None:
        """Builds the nextest filterset that leaves out the skipped tests.

        Args:
            skips (dict): What `load_skips` returned.
            user_filter (Optional[str]): A filterset the caller wants to narrow the run to.

        Returns:
            Optional[str]: The expression for `-E`, or None if nothing narrows the run.
        """
        # A filter may span lines in the TOML, one test to a line; nextest wants one line.
        terms = [f"({' '.join(entry['filter'].split())})" for entry in skips.get("test", [])]
        parts = []
        if user_filter:
            parts.append(f"({user_filter})")
        if terms:
            parts.append(f"not ({' | '.join(terms)})")
        return " & ".join(parts) if parts else None

    @classmethod
    def ensure_nextest(cls) -> str | None:
        """Installs the pinned cargo-nextest into the builder's cache, verified against its checksum.

        Returns:
            Optional[str]: The directory holding `cargo-nextest`, or None if it could not be installed.
        """
        import tarfile

        name = "cargo-nextest.exe" if sys.platform == WINDOWS else "cargo-nextest"
        binary = str(pathlib.Path(TOOLS_DIR, name))
        stamp = str(pathlib.Path(TOOLS_DIR, "cargo-nextest.version"))
        if pathlib.Path(binary).is_file() and pathlib.Path(stamp).is_file():
            with pathlib.Path(stamp).open() as handle:
                if handle.read().strip() == NEXTEST_VERSION:
                    return TOOLS_DIR

        target = CodexBrandedBuilder.host_target()
        if target.endswith(MAC_TARGET_SUFFIX):
            target = f"universal{MAC_TARGET_SUFFIX}"
        expected = NEXTEST_SHA256.get(target)
        if expected is None:
            _say(f"❌ No pinned cargo-nextest {NEXTEST_VERSION} checksum for {target}.")
            return None
        pathlib.Path(TOOLS_DIR).mkdir(exist_ok=True, parents=True)
        archive = str(pathlib.Path(TOOLS_DIR, f"cargo-nextest-{NEXTEST_VERSION}.tar.gz"))
        _say(f"📥 Fetching cargo-nextest {NEXTEST_VERSION}...")
        try:
            CodexBrandedBuilder.download(
                NEXTEST_URL.format(version=NEXTEST_VERSION, target=target), archive
            )
        except OSError as exc:
            _say(f"❌ Could not download cargo-nextest: {exc}")
            return None
        digest = hashlib.sha256()
        with pathlib.Path(archive).open("rb") as handle:
            for chunk in iter(lambda: handle.read(1 << 20), b""):
                digest.update(chunk)
        if digest.hexdigest() != expected:
            pathlib.Path(archive).unlink()
            _say("❌ cargo-nextest failed its checksum; not using it.")
            return None
        with tarfile.open(archive) as tar:
            member = tar.getmember(name)
            source = tar.extractfile(member)
            if source is None:
                return None
            with source, pathlib.Path(binary).open("wb") as out:
                shutil.copyfileobj(source, out)
        pathlib.Path(binary).chmod(0o755)
        pathlib.Path(archive).unlink()
        with pathlib.Path(stamp).open("w") as handle:
            handle.write(f"{NEXTEST_VERSION}\n")
        return TOOLS_DIR

    @classmethod
    def reset_workspace_version(cls, source_dir: str) -> None:
        """Puts the exported workspace back at version 0.0.0, the version its tests are written for.

        Upstream's tests run on `main`, where every workspace crate is 0.0.0; its release job bumps
        the version just before building, so the release tag Ragon pins says 0.158.0 and ~30 TUI
        snapshots ("OpenAI Codex (v0.0.0)", "Update available! 0.0.0 -> 9.9.9") fail on an
        unmodified checkout of it. Only the test export is changed; `ragon` keeps its version.

        Args:
            source_dir (str): The exported tree.
        """
        manifest = str(pathlib.Path(source_dir, "codex-rs", "Cargo.toml"))
        with pathlib.Path(manifest).open() as handle:
            text = handle.read()
        text = re.sub(
            r'(\[workspace\.package\]\s*\nversion = )"[^"]+"', r'\1"0.0.0"', text, count=1
        )
        with pathlib.Path(manifest).open("w") as handle:
            handle.write(text)

    @staticmethod
    def _copy_snapshot_overlay(workspace_dir: str) -> bool:
        """Copy Ragon's snapshot overlay files onto the exported workspace."""
        overlay_dir = CodexBrandedBuilder._long_path(SNAPSHOT_OVERLAY_DIR)
        if not pathlib.Path(overlay_dir).is_dir():
            return True
        workspace_dir = CodexBrandedBuilder._long_path(workspace_dir)
        for root, _, files in os.walk(overlay_dir):
            for name in files:
                relative = os.path.relpath(str(pathlib.Path(root, name)), overlay_dir)
                target = str(pathlib.Path(workspace_dir, relative))
                if not pathlib.Path(target).is_file():
                    # The test it belonged to was renamed or removed upstream.
                    _say(f"❌ codex-tests/snapshots/{relative} replaces no upstream snapshot.")
                    _say(
                        "💡 Regenerate the overlay with `ragon-admin codex test --accept-snapshots`."
                    )
                    return False
                shutil.copyfile(str(pathlib.Path(root, name)), target)
        return True

    @classmethod
    def apply_test_overlay(cls, source_dir: str) -> bool:
        """Gives the test export Ragon's expectations for the renamed TUI.

        Copies `codex-tests/snapshots/` over the export's `codex-rs/` and applies the test-only
        diffs in `codex-tests/patches/`, after the product patches. Only test files change.

        Args:
            source_dir (str): The exported, patched tree.

        Returns:
            bool: True if every overlay file had an original to replace and every diff applied.
        """
        workspace_dir = str(pathlib.Path(source_dir, "codex-rs"))
        if not cls._copy_snapshot_overlay(workspace_dir):
            return False
        patches = (
            sorted(
                str(pathlib.Path(TEST_PATCHES_DIR, name))
                for name in [entry.name for entry in pathlib.Path(TEST_PATCHES_DIR).iterdir()]
                if name.endswith(".patch")
            )
            if pathlib.Path(TEST_PATCHES_DIR).is_dir()
            else []
        )
        for patch in patches:
            if CodexBrandedBuilder.git_apply(source_dir, "--check", patch).returncode != 0:
                _say(
                    f"❌ codex-tests/patches/{pathlib.Path(patch).name} does not apply to the test export."
                )
                return False
            CodexBrandedBuilder.git_apply(source_dir, patch).check_returncode()
        return True

    @staticmethod
    def _hash_snapshot(path: pathlib.Path) -> str:
        """Return the SHA-256 hex digest of one snapshot file."""
        with path.open("rb") as handle:
            return hashlib.sha256(handle.read()).hexdigest()

    @classmethod
    def snapshot_hashes(cls, workspace_dir: str) -> dict:
        """Hashes every insta snapshot file in the export.

        Args:
            workspace_dir (str): The exported `codex-rs` directory.

        Returns:
            dict: Path relative to `codex-rs` → SHA-256 of its content.
        """
        hashes = {}
        workspace_dir = CodexBrandedBuilder._long_path(workspace_dir)
        for root, dirs, files in os.walk(workspace_dir):
            dirs[:] = [d for d in dirs if d != CARGO_TARGET_DIR_NAME]
            for name in files:
                if name.endswith(".snap"):
                    snap_path = pathlib.Path(root, name)
                    relative = pathlib.PurePath(os.path.relpath(str(snap_path), workspace_dir))
                    hashes[relative.as_posix()] = cls._hash_snapshot(snap_path)
        return hashes

    @classmethod
    def differs_only_by_name(cls, upstream: str, ragon: str) -> bool:
        """Tells whether a snapshot differs from upstream's by the on-screen name and nothing else.

        Both are reduced the same way: each name to one token, then whitespace and the box
        rules dropped, because the shorter name leaves padding behind and can shift a wrap.
        Any other change (a word, a symbol, a row of content) survives the reduction.

        Args:
            upstream (str): Upstream's snapshot.
            ragon (str): The snapshot the patched tree produced.

        Returns:
            bool: True if the two reduce to the same text.
        """

        def reduce(text: str) -> str:
            # insta's header (`source:`, `expression:`) is left as it is; only the body matters.
            body = text.split("\n---\n", 1)[-1]
            for name in (*UPSTREAM_NAMES, RAGON_NAME):
                body = body.replace(name, "\x00")
            return re.sub(r"[\s│─]+", "", body)

        return reduce(upstream) == reduce(ragon)

    @classmethod
    def accept_snapshots(cls, before: dict) -> int:
        """Copies the snapshots a run rewrote into `codex-tests/snapshots/`, if only the name changed.

        Args:
            before (dict): `snapshot_hashes` of the export before the run.

        Returns:
            int: 0 if every rewritten snapshot was accepted, 1 if any needs a person to look at it.
        """
        workspace_dir = CodexBrandedBuilder._long_path(
            str(pathlib.Path(TEST_SOURCE_DIR, "codex-rs"))
        )
        overlay_dir = CodexBrandedBuilder._long_path(SNAPSHOT_OVERLAY_DIR)
        commit = CodexBrandedBuilder.source_commit()
        after = cls.snapshot_hashes(workspace_dir)
        changed = sorted(path for path, digest in after.items() if before.get(path) != digest)
        refused = []
        for relative in changed:
            with pathlib.Path(str(pathlib.Path(workspace_dir, relative))).open() as handle:
                ragon = handle.read()
            upstream = subprocess.run(
                [
                    "git",
                    "-C",
                    str(pathlib.Path(REPO_ROOT, "codex")),
                    "show",
                    f"{commit}:codex-rs/{relative}",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            if upstream.returncode != 0 or not cls.differs_only_by_name(upstream.stdout, ragon):
                refused.append(relative)
                continue
            target = str(pathlib.Path(overlay_dir, relative))
            pathlib.Path(target).parent.mkdir(exist_ok=True, parents=True)
            with pathlib.Path(target).open("w") as handle:
                handle.write(ragon)
        pending = [
            os.path.relpath(str(pathlib.Path(root, name)), workspace_dir)
            for root, dirs, files in os.walk(workspace_dir)
            for name in files
            if name.endswith(".pending-snap")
        ]
        _say(f"📸 {len(changed) - len(refused)} snapshot(s) accepted into codex-tests/snapshots/.")
        for relative in refused:
            _say(f"⚠️ Not accepted, differs from upstream by more than the name: {relative}")
        for relative in pending:
            _say(f"⚠️ Inline snapshot changed; edit it in codex-tests/patches/: {relative}")
        return 1 if refused or pending else 0

    @classmethod
    def has_disk_space(cls) -> bool:
        """Checks there is room for the test build before starting it.

        A full disk takes down more than this run: the model server, the web chat's database and
        any other build on the machine fail with it.

        Returns:
            bool: True if the build fits.
        """

        def size_gib(path: str) -> float:
            total = 0
            for root, _, files in os.walk(path):
                for name in files:
                    with contextlib.suppress(OSError):
                        total += os.lstat(str(pathlib.Path(root, name))).st_size
            return total / 2**30

        free = shutil.disk_usage(BUILD_CACHE_DIR).free / 2**30
        needed = max(0.0, TEST_BUILD_DISK_GIB - size_gib(TEST_TARGET_DIR))
        if free < needed:
            _say(
                f"❌ The upstream test build needs about {needed:.0f} GiB more disk; {free:.0f} GiB is free."
            )
            _say(f"💡 Free some space, or remove an old test build: {TEST_TARGET_DIR}")
            return False
        return True

    @classmethod
    def inside_seatbelt(cls) -> bool:
        """Says so when the run is inside macOS's Seatbelt sandbox, which allows no second one.

        Returns:
            bool: Whether it is; the sandbox tests would all fail.
        """
        if os.environ.get(SEATBELT_ENV) != SEATBELT:
            return False
        _say(
            "❌ This run is inside macOS's Seatbelt sandbox, where the sandbox tests cannot start "
            "their own. Run it from a terminal outside Codex or Ragon."
        )
        return True

    @classmethod
    def temp_root(cls) -> str:
        """Names the directory the tests' own temporary directory goes under.

        Returns:
            str: The caller's temporary root, or `/tmp` for the one a Mac sets by itself, whose
                length leaves no room for a Unix socket's path (104 bytes there).
        """
        root = tempfile.gettempdir()
        on_mac = CodexBrandedBuilder.host_target().endswith(MAC_TARGET_SUFFIX)
        return UPSTREAM_TEMP_ROOT if on_mac and MAC_TEMP_ROOT.fullmatch(root) else root

    @classmethod
    def stray_project_markers(cls) -> list[str]:
        """Lists project markers in the system temporary directory, above every test's own.

        Returns:
            List[str]: Their paths.
        """
        root = cls.temp_root()
        return [
            str(pathlib.Path(root, name))
            for name in PROJECT_MARKERS
            if os.path.lexists(str(pathlib.Path(root, name)))
        ]

    @classmethod
    def unusual_temp_root(cls) -> str | None:
        """Names the temporary root the tests' own directory goes under, when it is not `/tmp`.

        `make_temp_dir` keeps its name safe but not its parent's. A longer root (a `TMPDIR` such as
        `~/.cache/x-y/tmp`) pushes the app-server's Unix sockets past the 108-byte limit, puts a
        `-` in the paths the external-agent migration tests decode, and moves the pet-image path
        onto a `cG5n` boundary: about seventeen upstream tests fail for it alone.

        Returns:
            str | None: The root, or None when it is `/tmp`.
        """
        root = cls.temp_root()
        return None if os.path.normpath(root) == UPSTREAM_TEMP_ROOT else root

    @classmethod
    def make_temp_dir(cls) -> str:
        """Creates the tests' private temporary directory.

        Its name is letters and digits only. The external-agent migration tests encode a project's
        path into a directory name with `-`, `.` and `_` as separators and decode it again, so a
        temporary root containing any of them (`ragon-codex-tests-x_y`) decodes to a different
        path and four of them fail. It is also outside any repository: the skills tests treat an
        ancestor holding `.git` as a project root.

        Its length matters too. A pet-image test base64-encodes the path of a file named
        `frame.png` and asserts the output does not contain `cG5n`, the encoding of `png`, to show
        the image was not sent inline; but the path's own encoding contains `cG5n` whenever `png`
        starts at a multiple of three bytes. `/tmp/pct` plus 11 characters keeps it off one, as
        upstream's `/tmp/.tmpXXXXXX` is; 10 put it on one and failed the test.

        Returns:
            str: The directory, mode 0700.
        """
        import secrets
        import string

        alphabet = string.ascii_lowercase + string.digits
        while True:
            path = str(
                pathlib.Path(
                    cls.temp_root(),
                    "pct" + "".join(secrets.choice(alphabet) for _ in range(11)),
                )
            )
            try:
                pathlib.Path(path).mkdir(mode=0o700)
                return path
            except FileExistsError:
                continue

    @classmethod
    def environment(
        cls,
        rusty_v8: dict,
        tools_dir: str,
        jobs: int,
        temp_dir: str,
        accept_snapshots: bool = False,
    ) -> dict:
        """Builds the environment for Cargo and the tests.

        Args:
            rusty_v8 (dict): The V8 variables from `CodexBrandedBuilder.fetch_rusty_v8`.
            tools_dir (str): Where `cargo-nextest` is.
            jobs (int): Parallel compile jobs.
            temp_dir (str): A private, short temporary directory for the tests.
            accept_snapshots (bool): Let insta rewrite snapshot files instead of failing on them.

        Returns:
            dict: The environment.
        """
        environment = DesktopRunner._environment()
        real_home = str(pathlib.Path("~").expanduser())
        # Named before HOME moves, or rustup and Cargo would look for their toolchains in the
        # empty test home.
        environment.setdefault("RUSTUP_HOME", str(pathlib.Path(real_home, ".rustup")))
        environment.setdefault("CARGO_HOME", str(pathlib.Path(real_home, ".cargo")))
        environment["PATH"] = os.pathsep.join([tools_dir, environment.get("PATH", "")])
        environment.update(rusty_v8)
        linker_dir = cls.lld_dir()
        environment.update(
            {
                "HOME": TEST_HOME_DIR,
                # Private (0700) and short. Tests bind Unix sockets under it, which must stay within
                # SUN_LEN (108 bytes), and refuse a socket directory other users can write, as /tmp is.
                "TMPDIR": temp_dir,
                # Several CLI snapshots record an error's text exactly; with a captured backtrace
                # anyhow appends "Stack backtrace:" to it and they fail. Panics still print theirs.
                "RUST_LIB_BACKTRACE": "0",
                "CARGO_TARGET_DIR": TEST_TARGET_DIR,
                "CARGO_INCREMENTAL": "0",
                "CARGO_BUILD_JOBS": str(jobs),
                # No debug info in the test binaries. With upstream's line tables each of the ~280 is
                # about 1 GB, 88 GB in all, and a second tree (a variant, a stale RUSTFLAGS) doubles it:
                # that filled this machine's disk. Panic messages keep their file and
                # line either way; only backtraces lose them.
                f"CARGO_PROFILE_{CARGO_PROFILE.upper().replace('-', '_')}_DEBUG": "false",
                f"CARGO_PROFILE_{CARGO_PROFILE.upper().replace('-', '_')}_STRIP": "debuginfo",
                # Upstream's `just test` and CI both set this: some tests recurse deeply.
                "RUST_MIN_STACK": "8388608",
                # The launcher leaves the tests' command lines alone (ragon-rs, UPSTREAM_TESTS_ENV).
                "RAGON_UPSTREAM_TESTS": "1",
                "DREAMFERENCE_VLLM_HOST": CLOSED_MODEL_HOST,
                # ragon-rs/web/tests/admin_emergency_real_cli.rs runs this checkout's `ragon-admin`.
                "RAGON_ADMIN_PYTHON": sys.executable,
                "RAGON_ADMIN_REPO": REPO_ROOT,
                **ServiceKey.environment(),
                ADAPTER_ENV: "",
                # codex-bwrap compiles a vendored bubblewrap that needs libcap's headers. Ragon does
                # not ship it (the sandbox runs the system's /usr/bin/bwrap), and the crate's build
                # script offers this switch for machines without them.
                "CODEX_SKIP_BWRAP_BUILD": "1",
            }
        )
        if (sys.platform, platform.machine()) == LINUX_ARM64:
            # Both upstream lookups must use the host from this build, even if the shell names one.
            host = str(pathlib.Path(TEST_TARGET_DIR, CARGO_PROFILE, "codex-code-mode-host"))
            environment["CARGO_BIN_EXE_codex-code-mode-host"] = host
            environment["CARGO_BIN_EXE_codex_code_mode_host"] = host
        if accept_snapshots:
            environment.update({"INSTA_UPDATE": "always", "INSTA_FORCE_PASS": "1"})
        else:
            # A developer's INSTA_UPDATE must not turn a failing snapshot into a rewritten one.
            environment.update({"INSTA_UPDATE": "no"})
            environment.pop("INSTA_FORCE_PASS", None)
        if accept_snapshots:
            # insta refuses to write snapshots when it believes it is on CI.
            environment.pop("CI", None)
        environment.pop("RUST_BACKTRACE", None)
        environment.pop("DREAMFERENCE_CONFIG_PATH", None)
        environment.pop("CODEX_HOME", None)
        # With a certificate override Codex chooses rustls, and its TLS tests need the native client.
        environment.pop("CODEX_CA_CERTIFICATE", None)
        environment.pop("SSL_CERT_FILE", None)
        # Debian's bash reads .bashrc and not BASH_ENV when it takes itself for sshd's first shell
        # (`SSH_CLIENT` with `SHLVL` below 2): a run started over ssh fails the shell snapshot tests.
        for name in (*SSH_LOGIN_ENVS, *SANDBOX_ENVS):
            environment.pop(name, None)
        # No test starts the file index over the real home's folders (docs/dev/testing.md).
        environment["DREAMFERENCE_RAGON_DOCS"] = "0"
        if linker_dir:
            # GNU ld peaks at ~4 GB linking a test binary, and six links at once overran a 22 GiB
            # cap. The toolchain's own lld needs a fraction of that and nothing installed.
            environment["RUSTFLAGS"] = f"-C link-arg=-fuse-ld=lld -C link-arg=-B{linker_dir}"
        return environment

    @classmethod
    def lld_dir(cls) -> str | None:
        """Finds the `gcc-ld` directory of the pinned toolchain, whose `ld.lld` gcc can link with.

        Returns:
            Optional[str]: The directory, or None if this toolchain has none or the host is a Mac,
                which links with Apple's own linker.
        """
        rustup_home = os.environ.get("RUSTUP_HOME", str(pathlib.Path("~/.rustup").expanduser()))
        target = CodexBrandedBuilder.host_target()
        if target.endswith(MAC_TARGET_SUFFIX):
            return None
        toolchains = str(pathlib.Path(rustup_home, "toolchains"))
        if not pathlib.Path(toolchains).is_dir():
            return None
        for name in sorted([entry.name for entry in pathlib.Path(toolchains).iterdir()]):
            candidate = str(
                pathlib.Path(toolchains, name, "lib", "rustlib", target, "bin", "gcc-ld")
            )
            if (
                name.startswith("1.95.0")
                and pathlib.Path(str(pathlib.Path(candidate, "ld.lld"))).is_file()
            ):
                return candidate
        return None

    @classmethod
    def test_targets(cls, workspace_dir: str, package: str, environment: dict) -> list[str]:
        """Lists a workspace package's integration-test targets.

        Args:
            workspace_dir (str): The exported `codex-rs` directory.
            package (str): The package name.
            environment (dict): The environment Cargo runs in.

        Returns:
            List[str]: The names of its `test` targets.
        """
        metadata = subprocess.run(
            ["cargo", "metadata", "--no-deps", "--format-version", "1"],
            cwd=workspace_dir,
            env=environment,
            capture_output=True,
            text=True,
            check=True,
        )
        for entry in json.loads(metadata.stdout)["packages"]:
            if entry["name"] == package:
                return [t["name"] for t in entry["targets"] if TEST_TARGET_KIND in t["kind"]]
        raise ValueError(f"no package {package} in the upstream workspace")

    @classmethod
    def commands(
        cls,
        skips: dict,
        workspace_dir: str,
        environment: dict,
        user_filter: str | None,
        test_threads: int,
    ) -> list[list[str]]:
        """Builds the Cargo commands of one run, in order.

        Every workspace binary is built first, because integration tests start other crates'
        binaries (the CLI starts `codex-code-mode-host`, for one) and nextest builds only the
        tested packages' own. A package with a skipped target is tested in a run of its own that
        names its other targets, since Cargo cannot leave one test target out of a workspace build.

        Args:
            skips (dict): What `load_skips` returned.
            workspace_dir (str): The exported `codex-rs` directory.
            environment (dict): The environment Cargo runs in.
            user_filter (Optional[str]): A filterset to narrow the run to.
            test_threads (int): Tests run at once.

        Returns:
            List[List[str]]: The commands.
        """
        excluded = [entry["name"] for entry in skips.get("package", [])]
        skipped_targets: dict = {}
        for entry in skips.get("target", []):
            skipped_targets.setdefault(entry["package"], set()).add(entry["test"])
        filterset = cls.filterset(skips, user_filter)
        nextest = [
            # Not `cargo nextest`: Cargo exports SSL_CERT_FILE to every subcommand, and the tests would
            # see the certificate override that `environment` removes.
            "cargo-nextest",
            "nextest",
            "run",
            "--cargo-profile",
            CARGO_PROFILE,
            "--no-fail-fast",
            "--test-threads",
            str(test_threads),
            "--status-level",
            environment.get("NEXTEST_STATUS_LEVEL", "fail"),
            "--final-status-level",
            "fail",
            # A filter (`-E 'package(codex-tui)'`) can leave one of the run's commands with no
            # test at all, which nextest otherwise reports as a failure (exit 4).
            "--no-tests",
            "pass",
        ]
        if filterset:
            nextest += ["-E", filterset]

        excludes = [arg for name in excluded for arg in ("--exclude", name)]
        commands = [
            ["cargo", "build", "--profile", CARGO_PROFILE, "--workspace", *excludes, "--bins"]
        ]
        commands.append(
            nextest
            + ["--workspace", *excludes]
            + [arg for name in sorted(skipped_targets) for arg in ("--exclude", name)]
        )
        for package in sorted(skipped_targets):
            kept = [
                name
                for name in cls.test_targets(workspace_dir, package, environment)
                if name not in skipped_targets[package]
            ]
            # ragon-launcher is built alongside, never tested here: it is what turns on vendored
            # OpenSSL for the whole build (ragon-rs/Cargo.toml), and Cargo unifies features only
            # across the packages one invocation builds. Without it openssl-sys looks for system
            # headers this machine does not have.
            only_this = cls.filterset(
                skips,
                f"package({package})"
                if not user_filter
                else f"package({package}) & ({user_filter})",
            )
            commands.append(
                nextest[: nextest.index(NEXTEST_FILTER_FLAG)]
                if NEXTEST_FILTER_FLAG in nextest
                else list(nextest)
            )
            commands[-1] += [
                "-E",
                only_this,
                "-p",
                package,
                "-p",
                LAUNCHER_PACKAGE,
                "--lib",
                "--bins",
            ]
            commands[-1] += [arg for name in kept for arg in ("--test", name)]
        return commands

    @classmethod
    def scoped(cls, command: list[str], memory_max: str) -> list[str]:
        """Wraps a command in a transient systemd scope with a memory cap, when systemd is there.

        Args:
            command (List[str]): The command.
            memory_max (str): The cap, in systemd's syntax.

        Returns:
            List[str]: The command to run.
        """
        if not shutil.which("systemd-run"):
            return command
        wrapped = [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            # Named, so that `out_of_memory` can ask how it ended.
            f"{SCOPE_UNIT_FLAG}ragon-codex-test-{uuid.uuid4().hex}",
            "-p",
            f"MemoryMax={memory_max}",
            "-p",
            "MemorySwapMax=0",
            "--",
        ]
        # Raises the OOM score so that, if the host runs short anyway, the kernel and earlyoom
        # pick the tests before the model server.
        if shutil.which("choom"):
            wrapped += ["choom", "-n", "1000", "--"]
        return wrapped + command

    @classmethod
    def out_of_memory(cls, scoped: list[str]) -> bool:
        """Says whether a scope that has ended was stopped at its memory cap, and forgets the scope.

        Args:
            scoped (List[str]): The command that ran, from `scoped`.

        Returns:
            bool: True if systemd recorded an out-of-memory kill in it.
        """
        name = next((arg for arg in scoped if arg.startswith(SCOPE_UNIT_FLAG)), None)
        if name is None:
            return False
        unit = f"{name.removeprefix(SCOPE_UNIT_FLAG)}.scope"
        systemctl = ["systemctl", "--user"]
        shown = subprocess.run(
            [*systemctl, "show", unit, "--property=Result", "--value"],
            capture_output=True,
            text=True,
            check=False,
        )
        if shown.stdout.strip() != OUT_OF_MEMORY_RESULT:
            return False
        # systemd keeps a failed scope, with its result, until it is told to forget it.
        subprocess.run([*systemctl, "reset-failed", unit], capture_output=True, check=False)
        return True

    @classmethod
    def install_toolchain(cls, workspace_dir: str) -> bool:
        """Has rustup fetch the toolchain the workspace pins, before `lld_dir` looks for its linker.

        rustup fetches it at the first Cargo command. On a machine that never built Codex that was
        after `environment`, so the whole test build linked with GNU ld, at ~4 GB a link.

        Args:
            workspace_dir (str): The exported `codex-rs` directory.

        Returns:
            bool: True if Cargo runs there.
        """
        environment = DesktopRunner._environment()
        cargo = shutil.which("cargo", path=environment.get("PATH"))
        if cargo and not subprocess.call([cargo, "--version"], cwd=workspace_dir, env=environment):
            return True
        _say("❌ Cargo does not run with the toolchain Codex pins (codex-rs/rust-toolchain.toml).")
        return False

    @classmethod
    def _prepare_test_tree(cls) -> tuple[dict, str] | None:
        """Prepare the exported Codex test tree and return `(rusty_v8, tools_dir)` when ready."""
        if not CodexBrandedBuilder.prepare_source(TEST_SOURCE_DIR):
            return None
        cls.reset_workspace_version(TEST_SOURCE_DIR)
        if not cls.apply_test_overlay(TEST_SOURCE_DIR):
            return None
        if not cls.install_toolchain(str(pathlib.Path(TEST_SOURCE_DIR, "codex-rs"))):
            return None
        rusty_v8 = CodexBrandedBuilder.fetch_rusty_v8(TEST_SOURCE_DIR)
        tools_dir = cls.ensure_nextest()
        if rusty_v8 is None or tools_dir is None:
            return None
        return rusty_v8, tools_dir

    @classmethod
    def run(
        cls,
        user_filter: str | None = None,
        test_threads: int = DEFAULT_TEST_THREADS,
        jobs: int = DEFAULT_BUILD_JOBS,
        memory_max: str = DEFAULT_MEMORY_MAX,
        accept_snapshots: bool = False,
    ) -> int:
        """Exports and patches Codex, then builds and runs its tests except the skipped ones.

        Args:
            user_filter (Optional[str]): A nextest filterset to narrow the run to.
            test_threads (int): Tests run at once.
            jobs (int): Parallel compile jobs.
            memory_max (str): Memory the whole run may use.
            accept_snapshots (bool): Rewrite the snapshots the run selects and copy the ones that
                differ from upstream by the name alone into `codex-tests/snapshots/`.

        Returns:
            int: 0 if every test that ran passed, non-zero otherwise.

        On Windows this runs the sandbox crate alone (`CodexWindowsSandboxTests`).
        """
        if sys.platform == WINDOWS:
            return cls._run_windows(user_filter, test_threads, jobs)
        import fcntl

        if cls.inside_seatbelt() or not DesktopInstaller.install_rust():
            return 1
        skips = cls.load_skips()
        pathlib.Path(BUILD_CACHE_DIR).mkdir(exist_ok=True, parents=True)
        if not cls.has_disk_space():
            return 1
        markers_before = cls.stray_project_markers()
        warnings = [
            f"⚠️ {marker} makes {cls.temp_root()} a project root to the upstream tests; "
            "the skills tests will fail until it is removed."
            for marker in markers_before
        ]
        temp_root = cls.unusual_temp_root()
        if temp_root is not None:
            warnings.append(
                f"⚠️ The tests' temporary directory goes under {temp_root}, not /tmp; about "
                "seventeen upstream tests (Unix socket paths, path decoding) fail there. "
                "Run with TMPDIR=/tmp."
            )
        for warning in warnings:
            _say(warning)
        with pathlib.Path(str(pathlib.Path(BUILD_CACHE_DIR, ".test.lock"))).open("w") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                _say("❌ Another upstream test run is using the test tree.")
                return 1
            prepared = cls._prepare_test_tree()
            if prepared is None:
                return 1
            rusty_v8, tools_dir = prepared
            shutil.rmtree(TEST_HOME_DIR, ignore_errors=True)
            pathlib.Path(TEST_HOME_DIR).mkdir(parents=True)
            temp_dir = cls.make_temp_dir()
            try:
                before = cls.snapshot_hashes(str(pathlib.Path(TEST_SOURCE_DIR, "codex-rs")))
                environment = cls.environment(rusty_v8, tools_dir, jobs, temp_dir, accept_snapshots)
                status = cls._run_commands(
                    skips,
                    environment,
                    user_filter,
                    test_threads,
                    memory_max,
                )
                status = cls.accept_snapshots(before) or status if accept_snapshots else status
                for marker in sorted(set(cls.stray_project_markers()) - set(markers_before)):
                    _say(f"⚠️ A test left {marker} behind; remove it before the next run.")
                return status
            finally:
                shutil.rmtree(temp_dir, ignore_errors=True)

    @classmethod
    def _run_windows(cls, user_filter: str | None, test_threads: int, jobs: int) -> int:
        """Prepare the test export and run the Windows sandbox crate's tests in it."""
        if not DesktopInstaller.install_rust():
            return 1
        pathlib.Path(BUILD_CACHE_DIR).mkdir(exist_ok=True, parents=True)
        if not CodexBrandedBuilder.prepare_source(TEST_SOURCE_DIR):
            return 1
        cls.reset_workspace_version(TEST_SOURCE_DIR)
        if not cls.apply_test_overlay(TEST_SOURCE_DIR):
            return 1
        tools_dir = cls.ensure_nextest()
        if tools_dir is None:
            return 1
        workspace_dir = str(pathlib.Path(TEST_SOURCE_DIR, "codex-rs"))
        if not cls.install_toolchain(workspace_dir):
            return 1
        narrowing = {"jobs": str(jobs), "test_threads": str(test_threads)}
        if user_filter:
            narrowing["filter"] = user_filter
        return CodexWindowsSandboxTests.run(
            workspace_dir,
            TEST_TARGET_DIR,
            tools_dir,
            CARGO_PROFILE,
            narrowing,
        )

    @classmethod
    def _run_commands(
        cls,
        skips: dict,
        environment: dict,
        user_filter: str | None = None,
        test_threads: int = DEFAULT_TEST_THREADS,
        memory_max: str = DEFAULT_MEMORY_MAX,
    ) -> int:
        """Run one test run's commands while `run()` holds the lock and owns the directories."""
        workspace_dir = str(pathlib.Path(TEST_SOURCE_DIR, "codex-rs"))
        skipped = sum(len(skips[kind]) for kind in skips)
        _say(
            f"🧪 Running the upstream tests on Ragon's tree ({skipped} skip-list entries, "
            f"see {os.path.relpath(SKIP_FILE, REPO_ROOT)})..."
        )
        status = 0
        # Upstream's CI runs under umask 022. Under 002, common on desktop Linux, every temporary
        # directory a test creates is group-writable, and the IDE-context tests rightly refuse a
        # socket in one ("socket directory is writable by other users").
        previous_umask = os.umask(0o022)
        try:
            for command in cls.commands(
                skips, workspace_dir, environment, user_filter, test_threads
            ):
                scoped = cls.scoped(command, memory_max)
                code = subprocess.call(scoped, cwd=workspace_dir, env=environment)
                # systemd stops the whole scope with SIGTERM when it runs out of memory, so the
                # tests did not fail: they never ran, or not all of them.
                if code != 0 and cls.out_of_memory(scoped):
                    _say(
                        f"❌ The run ran out of memory (cap {memory_max}) and was stopped; no test "
                        "failed. Lower --jobs, or raise --memory-max below this machine's memory."
                    )
                    return 128 - code if code < 0 else code
                if code < 0:
                    _say(
                        f"❌ The run was stopped by {signal.Signals(-code).name}, not by a failing "
                        "test."
                    )
                    return 128 - code
                if command[1] == CARGO_BUILD_SUBCOMMAND and code != 0:
                    _say(
                        "❌ Building the upstream test binaries failed; see the cargo output above."
                    )
                    return code
                status = status or code
        finally:
            os.umask(previous_umask)
        _say(
            "✅ Every upstream test that applies to Ragon passed."
            if status == 0
            else "❌ Some upstream tests failed; see the summary above."
        )
        return status
