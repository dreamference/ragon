#!/usr/bin/env python3
"""Install a local signed Ragon plugin using the Marketplace verifier pinned by packaging."""

from __future__ import annotations

import argparse
import importlib.util
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unicodedata
import zipfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final
from xml.etree import ElementTree

from jetbrains_package import PLUGIN_ID, PackagingError, sha256_of, verify_zip

TOML_READER: Final = Path(__file__).resolve().parents[1] / "dreamference/toml_reader.py"
SIGNER_LOCK: Final = Path(__file__).resolve().parents[1] / "ide/jetbrains/signer.lock"
INSTALL_LOCK: Final = ".ragon-install.lock"
INSTALL_LEASE: Final = ".ragon-install.lease"
STAGE_PREFIX: Final = ".ragon-install-"
DEFAULT_DIR: Final = "ragon"
ROLLBACK_DIR: Final = "rollback"
RETIRED_DIR: Final = "retired"
WINDOWS: Final = "nt"
INSTALLER_COMMAND: Final = re.compile(
    r"""(?:^|[\s/\\"'])jetbrains_offline_install\.py(?:[\s"']|$)""",
    re.IGNORECASE,
)
# One line per process: its number, its parent's number and its command line.
PROCESS_LIST: Final = ("ps", "-A", "-ww", "-o", "pid=", "-o", "ppid=", "-o", "args=")
# Windows hides the command line of some processes; a Python one may then be an installer.
# The list also shows this command, so it must not contain the installer's name in one piece.
WINDOWS_PROCESS_LIST: Final = (
    "powershell",
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    "$ErrorActionPreference = 'Stop'; Get-CimInstance Win32_Process | ForEach-Object { "
    "$line = $_.CommandLine -replace '\\s+', ' '; "
    "if (-not $line -and $_.Name -like 'py*') { $line = 'jetbrains_offline_install' + '.py' }; "
    "'{0} {1} {2}' -f $_.ProcessId, $_.ParentProcessId, $line }",
)
MAX_ARCHIVE: Final = 128 << 20
MAX_EXPANDED: Final = 256 << 20
MAX_ENTRIES: Final = 8192
MAX_SMALL_FILE: Final = 1 << 20
MAX_PATH_LENGTH: Final = 512
MAX_PATH_DEPTH: Final = 16
JAR_SUFFIX: Final = ".jar"
DESCRIPTOR: Final = "META-INF/plugin.xml"
UNSAFE_COMPONENT: Final = re.compile(r'[\\:*?"<>|\x00-\x1f]')
WINDOWS_DEVICE_NAME: Final = re.compile(r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³]")


def enabled(config: Path) -> bool:
    """Read the flag from the user's Ragon config, as TOML 1.1 like every other part of Ragon."""
    spec = importlib.util.spec_from_file_location("toml_reader", TOML_READER)
    if spec is None or spec.loader is None:
        raise PackagingError(f"{TOML_READER.name} cannot be loaded")
    toml_reader = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(toml_reader)
    try:
        with config.open("rb") as stream:
            features = toml_reader.load(stream).get("features")
    except FileNotFoundError:
        return False
    return isinstance(features, dict) and features.get("jetbrains_plugin") is True


def snapshot(source: Path, target: Path, limit: int) -> None:
    """Copy a bounded regular file into the private staging directory."""
    before = source.lstat()
    if not stat.S_ISREG(before.st_mode) or before.st_size > limit:
        raise PackagingError(f"{source.name} must be a regular file of at most {limit} bytes")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    fd = os.open(source, flags | getattr(os, "O_BINARY", 0))
    with os.fdopen(fd, "rb") as incoming, target.open("xb") as staged:
        if not os.path.samestat(before, os.fstat(incoming.fileno())):
            raise PackagingError(f"{source.name} changed while opening")
        remaining = limit
        while chunk := incoming.read(min(remaining + 1, 1 << 20)):
            remaining -= len(chunk)
            if remaining < 0:
                raise PackagingError(f"{source.name} exceeded the size limit")
            staged.write(chunk)


def verify_signature(plugin: Path, signer: Path, certificate: Path) -> None:
    """Run the pinned JetBrains verifier against the operator's trusted certificate."""
    pin = next(
        (
            line.partition("=")[2].strip()
            for line in SIGNER_LOCK.read_text(encoding="utf-8").splitlines()
            if line.startswith("SIGNER_SHA256=")
        ),
        "",
    )
    if sha256_of(signer) != pin:
        raise PackagingError("signer JAR does not match the repository pin")
    java = shutil.which("java")
    if java is None:
        raise PackagingError("Java is required to verify the JetBrains plugin")
    env = os.environ.copy()
    for name in ("JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"):
        env.pop(name, None)
    try:
        subprocess.run(
            [java, "-jar", str(signer), "verify", "-in", str(plugin), "-cert", str(certificate)],
            cwd=plugin.parent,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=60,
            check=True,
        )
    except subprocess.CalledProcessError:
        raise PackagingError("JetBrains plugin signature did not verify") from None


def validate_members(archive: zipfile.ZipFile) -> None:
    """Reject ambiguous paths, special files, and oversized expansions before extraction."""
    entries = archive.infolist()
    if len(entries) > MAX_ENTRIES or sum(entry.file_size for entry in entries) > MAX_EXPANDED:
        raise PackagingError("plugin archive exceeds the install limit")
    paths: dict[str, tuple[str, bool]] = {}
    seen: set[str] = set()
    for entry in entries:
        name = entry.orig_filename.removesuffix("/")
        parts = name.split("/")
        if (
            len(name) > MAX_PATH_LENGTH
            or len(parts) > MAX_PATH_DEPTH
            or any(
                not part
                or part.endswith((" ", "."))
                or UNSAFE_COMPONENT.search(part)
                or WINDOWS_DEVICE_NAME.fullmatch(part.partition(".")[0].rstrip(" ").upper())
                for part in parts
            )
        ):
            raise PackagingError("unsafe plugin archive path")
        kind = stat.S_IFMT(entry.external_attr >> 16)
        if kind not in (0, stat.S_IFDIR if entry.is_dir() else stat.S_IFREG):
            raise PackagingError("plugin archive contains a special file")
        if unicodedata.normalize("NFC", name).casefold() in seen:
            raise PackagingError("plugin archive contains a duplicate path")
        seen.add(unicodedata.normalize("NFC", name).casefold())
        for depth in range(1, len(parts) + 1):
            prefix = "/".join(parts[:depth])
            node = (prefix, depth < len(parts) or entry.is_dir())
            normalized = unicodedata.normalize("NFC", prefix).casefold()
            if paths.setdefault(normalized, node) != node:
                raise PackagingError("plugin archive contains conflicting paths")


def plugin_ids(path: Path, *, installed: bool = False) -> list[str]:
    """Read plugin IDs from a plugin directory or a standalone JAR."""
    if not path.is_dir():
        return (
            list(jar_plugin_ids(path.resolve(), installed=installed))
            if path.suffix.lower() == JAR_SUFFIX and path.is_file()
            else []
        )
    ids = []
    for folder in (path, path / "classes"):
        descriptor = (folder / DESCRIPTOR).resolve()
        if not descriptor.is_file():
            continue
        with descriptor.open("rb") as stream:
            xml = stream.read(MAX_SMALL_FILE + 1)
        if len(xml) > MAX_SMALL_FILE:
            raise PackagingError(f"oversized plugin descriptor in {path.name!r}")
        ids.append((ElementTree.fromstring(xml).findtext("id") or "").strip())
    lib = path / "lib"
    if lib.is_dir():
        for index, file in enumerate(lib.iterdir()):
            if index >= MAX_ENTRIES:
                raise PackagingError("too many entries in the installed plugin")
            if file.suffix.lower() in (JAR_SUFFIX, ".zip") and file.is_file():
                ids.extend(jar_plugin_ids(file.resolve(), installed=installed))
    return ids


def jar_plugin_ids(file: Path, *, installed: bool) -> Iterator[str]:
    """Read the identity of each bounded descriptor in a single regular JAR."""
    info = file.lstat()
    if not stat.S_ISREG(info.st_mode) or (not installed and info.st_size > MAX_ARCHIVE):
        raise PackagingError("invalid plugin JAR")
    try:
        jar = zipfile.ZipFile(file)
    except (OSError, zipfile.BadZipFile):
        if installed:
            return
        raise
    with jar:
        for entry in jar.infolist():
            if entry.filename != DESCRIPTOR:
                continue
            if entry.file_size > MAX_SMALL_FILE:
                raise PackagingError("oversized plugin descriptor")
            xml = jar.read(entry)
            yield (ElementTree.fromstring(xml).findtext("id") or "").strip()


def installed_plugin_ids(path: Path) -> list[str]:
    """Name the existing plugin when scanning its descriptors fails."""
    try:
        return plugin_ids(path, installed=True)
    except (
        OSError,
        ValueError,
        zipfile.BadZipFile,
        ElementTree.ParseError,
        PackagingError,
        RuntimeError,
    ) as error:
        raise PackagingError(f"cannot inspect installed plugin {path.name!r}: {error}") from error


@contextmanager
def plugin_directory(path: Path) -> Iterator[Path]:
    """Use an existing, canonical IDE plugins directory and pin it on Linux."""
    path = path.absolute()
    if path.resolve() != path or not path.is_dir():
        raise PackagingError("use the absolute path of an existing IDE plugins directory")
    proc_fds = Path("/proc/self/fd")
    if not proc_fds.is_dir():
        yield path
        return
    fd = os.open(path, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        pinned = proc_fds / str(fd)
        if pinned.resolve() != path:
            raise PackagingError("IDE plugins directory changed")
        yield pinned
    finally:
        os.close(fd)


def running_processes() -> dict[int, tuple[int, str]]:
    """Map each process of this computer to its parent and its command line."""
    windows = os.name == WINDOWS
    listing = subprocess.run(
        WINDOWS_PROCESS_LIST if windows else PROCESS_LIST,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        encoding="utf-8",
        errors="replace",
        timeout=60,
        check=True,
    ).stdout
    processes = {}
    for line in filter(str.strip, listing.split("\n")):
        pid, parent, *command = line.split(None, 2)
        processes[int(pid)] = (int(parent), "".join(command))
    # A system that hides other users' processes also hides the first one.
    if not processes or (not windows and 1 not in processes):
        raise PackagingError("the process list is incomplete")
    return processes


def another_installer_runs() -> bool:
    """Look for an installer other than this process and the commands that started it."""
    processes = running_processes()
    pid = os.getpid()
    while pid in processes:
        pid, _ = processes.pop(pid)
    return any(INSTALLER_COMMAND.search(command) for _, command in processes.values())


def remove_old_marker(lock: Path) -> None:
    """Remove the lock directory of an older installer that no longer runs.

    The directory does not show whether its installer is alive, and neither does its age: a
    suspended one continues later. So every running installer counts as its owner.
    """
    if lock.resolve() != lock.parent.resolve() / lock.name or any(lock.iterdir()):
        raise PackagingError("unsafe installation lock directory")
    before = lock.lstat()
    try:
        running = another_installer_runs()
    except (OSError, ValueError, subprocess.SubprocessError, PackagingError):
        running = True
    after = lock.lstat()
    if (
        running
        or not os.path.samestat(before, after)
        or (before.st_mtime_ns, before.st_ctime_ns) != (after.st_mtime_ns, after.st_ctime_ns)
    ):
        raise PackagingError(
            "an older installer may still be running; "
            f"if none is, delete {lock.name!r} in the plugins directory"
        )
    lock.rmdir()


def claim_marker(plugins: Path) -> Path:
    """Keep installers without a lease file out, while holding the lease.

    They use a directory as their lock. Ours is a file with the same name: they can neither create
    nor remove it, and it appears and disappears in one step. One that is already there is stale,
    because we hold the lease.
    """
    lock = plugins / INSTALL_LOCK
    if os.path.lexists(lock):
        if stat.S_ISREG(lock.lstat().st_mode):
            return lock
        remove_old_marker(lock)
    lock.touch(mode=0o600, exist_ok=False)
    return lock


@contextmanager
def installation_lease(plugins: Path) -> Iterator[None]:
    """Lock a stable file that remains available after an interrupted install."""
    lease = plugins / INSTALL_LEASE
    if os.path.lexists(lease) and not stat.S_ISREG(lease.lstat().st_mode):
        raise PackagingError("unsafe installation lock file")
    fd = os.open(lease, os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0), 0o600)
    try:
        info = lease.lstat()
        if not stat.S_ISREG(info.st_mode) or not os.path.samestat(info, os.fstat(fd)):
            raise PackagingError("installation lock file changed")
        if os.name == WINDOWS:
            import msvcrt

            msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        marker = claim_marker(plugins)
        try:
            yield
        finally:
            # Remove the legacy marker so older installers can still run after this one.
            marker.unlink()
    finally:
        # Keep the lease file in place so every installer locks the same file.
        os.close(fd)


@contextmanager
def installation_stage(plugins: Path) -> Iterator[Path]:
    """Hold the install lock and keep the staging area if rollback fails."""
    with installation_lease(plugins):
        stage = Path(tempfile.mkdtemp(prefix=STAGE_PREFIX, dir=plugins))
        try:
            yield stage
        finally:
            rollback = stage / ROLLBACK_DIR
            if not os.path.lexists(rollback) or not any(rollback.iterdir()):
                shutil.rmtree(stage)


def installed_plugin(plugins: Path) -> Path | None:
    """Find the existing Ragon installation."""
    root = plugins.resolve()
    matches = []
    for child in plugins.iterdir():
        if child.name in {INSTALL_LOCK, INSTALL_LEASE}:
            continue
        ids = installed_plugin_ids(child)
        if PLUGIN_ID not in ids:
            continue
        if ids != [PLUGIN_ID] or not child.is_dir() or child.resolve() != root / child.name:
            raise PackagingError(f"cannot replace existing Ragon plugin at {child.name!r}")
        matches.append(child)
    if len(matches) > 1:
        names = ", ".join(sorted(child.name for child in matches))
        raise PackagingError(f"multiple Ragon plugins found: {names}")
    return matches[0] if matches else None


def default_destination(plugins: Path) -> Path:
    """Choose the directory of a first installation."""
    dest = plugins / DEFAULT_DIR
    if os.path.lexists(dest):
        raise PackagingError(f"another plugin occupies the installation directory {dest.name!r}")
    return dest


def previous_plugins(plugins: Path) -> list[tuple[Path, Path]]:
    """Find rollback data in the installer's private staging directories."""
    root = plugins.resolve()
    backups = []
    for stage in plugins.glob(f"{STAGE_PREFIX}*"):
        legacy = stage / "previous"
        rollback = stage / ROLLBACK_DIR
        if not (os.path.lexists(legacy) or os.path.lexists(rollback)):
            continue
        if stage.resolve() != root / stage.name:
            raise PackagingError("unsafe interrupted installation")
        if hasattr(os, "geteuid"):
            info = stage.stat()
            if info.st_uid != os.geteuid() or info.st_mode & (stat.S_IWGRP | stat.S_IWOTH):
                raise PackagingError("unsafe interrupted installation owner or permissions")
        if os.path.lexists(legacy):
            # Older installers stored the plugin directly and did not record its name.
            backups.append((legacy, plugins / DEFAULT_DIR))
        if os.path.lexists(rollback):
            if not rollback.is_dir() or rollback.resolve() != root / stage.name / rollback.name:
                raise PackagingError("unsafe interrupted installation rollback directory")
            backups.extend((backup, plugins / backup.name) for backup in rollback.iterdir())
    return backups


def retire_backup(stage: Path, backup: Path) -> None:
    """Make a superseded backup unusable for recovery in one step, before deleting it."""
    backup.rename(stage / RETIRED_DIR)


def restore_previous_plugin(plugins: Path) -> Path:
    """Restore a single interrupted replacement before attempting another."""
    installed = installed_plugin(plugins)
    backups = previous_plugins(plugins)
    if installed:
        for backup, _ in backups:
            stage = plugins / backup.relative_to(plugins).parts[0]
            retire_backup(stage, backup)
            shutil.rmtree(stage, ignore_errors=True)
        return installed
    if len(backups) > 1:
        raise PackagingError("multiple interrupted installations need recovery")
    if not backups:
        return default_destination(plugins)
    backup, dest = backups[0]
    if (
        os.path.lexists(dest)
        or not backup.is_dir()
        or backup.resolve() != plugins.resolve() / backup.relative_to(plugins)
        or installed_plugin_ids(backup) != [PLUGIN_ID]
    ):
        raise PackagingError(f"cannot restore previous Ragon plugin at {dest.name!r}")
    backup.rename(dest)
    return dest


def replace_plugin(plugins: Path, plugin: Path, top: str) -> str:
    """Stage extraction next to the destination and preserve the previous install on failure."""
    with installation_stage(plugins) as stage:
        incoming = stage / "incoming"
        with zipfile.ZipFile(plugin) as archive:
            archive.extractall(incoming)
        if plugin_ids((incoming / top).resolve()) != [PLUGIN_ID]:
            raise PackagingError("archive must contain exactly one Ragon plugin descriptor")
        dest = restore_previous_plugin(plugins)
        backup = stage / ROLLBACK_DIR / dest.name
        if os.path.lexists(dest):
            if dest.resolve() != plugins.resolve() / dest.name or installed_plugin_ids(dest) != [
                PLUGIN_ID
            ]:
                raise PackagingError(f"installation directory changed: {dest.name!r}")
            backup.parent.mkdir()
            dest.rename(backup)
        try:
            (incoming / top).rename(dest)
        except BaseException:
            if backup.exists():
                backup.rename(dest)
            raise
        if backup.exists():
            retire_backup(stage, backup)
    return dest.name


def main(argv: list[str] | None = None) -> int:
    """Verify local inputs and install into the selected IDE's plugins directory."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path, help="signed JetBrains plugin ZIP")
    parser.add_argument("--sha256", required=True, help="expected SHA-256 of the signed ZIP")
    parser.add_argument("--certificate", type=Path, required=True, help="trusted signing PEM")
    parser.add_argument("--signer", type=Path, required=True, help="locally staged signer JAR")
    parser.add_argument("--plugins-dir", type=Path, required=True, help="IDE's plugins directory")
    args = parser.parse_args(argv)
    home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".ragon")
    try:
        if not enabled(home / "config.toml"):
            raise PackagingError("enable [features] jetbrains_plugin in the user config first")
        if not re.fullmatch(r"[a-fA-F0-9]{64}", args.sha256):
            raise PackagingError("--sha256 must be a 64-digit hexadecimal digest")
        with tempfile.TemporaryDirectory(prefix="ragon-jb-verify-") as tmp:
            work = Path(tmp)
            plugin, signer, cert = (
                work / name for name in ("plugin.zip", "signer.jar", "cert.pem")
            )
            snapshot(args.zip, plugin, MAX_ARCHIVE)
            if sha256_of(plugin) != args.sha256.lower():
                raise PackagingError("plugin ZIP does not match the expected SHA-256")
            snapshot(args.signer, signer, MAX_ARCHIVE)
            snapshot(args.certificate, cert, MAX_SMALL_FILE)
            verify_signature(plugin, signer, cert)
            with zipfile.ZipFile(plugin) as archive:
                validate_members(archive)
            info = verify_zip(plugin)
            with plugin_directory(args.plugins_dir) as plugins:
                installed_name = replace_plugin(plugins, plugin, info["top"])
    except (
        OSError,
        ValueError,
        zipfile.BadZipFile,
        ElementTree.ParseError,
        subprocess.SubprocessError,
        PackagingError,
        RuntimeError,
    ) as error:
        print(f"JetBrains install failed: {error}", file=sys.stderr)  # noqa: T201
        return 1
    print(f"Installed Ragon {info['version']} to {args.plugins_dir.absolute() / installed_name}")  # noqa: T201
    return 0


if __name__ == "__main__":
    sys.exit(main())
