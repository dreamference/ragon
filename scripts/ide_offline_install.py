#!/usr/bin/env python3
"""Offline install of the editor extensions from the release (row IX6, requirement IE-6).

specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md. The VS Code `.vsix` and the JetBrains plugin zip ship
inside the Ragon release directory next to a `SHA256SUMS` file. This script needs no network and
no marketplace:

  find      list the editors found on this machine (VS Code family command lines, JetBrains config dirs)
  verify    check both files of a release directory against SHA256SUMS and their own descriptors
  install   verify, offer each editor found (a question, default no; --yes answers it), then install

A VS Code editor gets `<cli> --install-extension <vsix> --force`. A JetBrains product gets the plugin
zip unpacked into its user plugins directory, replacing an older copy of the plugin (close the IDE
first; it reads the directory on start). Nothing is installed when a checksum or descriptor check
fails, and nothing is installed into an editor the user declined.
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import tempfile
import sys
import zipfile
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path, PureWindowsPath
from typing import BinaryIO, Callable, Iterable, Iterator, Mapping
from xml.etree import ElementTree

sys.path.insert(0, str(Path(__file__).resolve().parent))
import jetbrains_package as jp  # noqa: E402

EXT_ID = "dreamference.ragon"
SUMS = "SHA256SUMS"
MAX_ARCHIVE = 128 << 20
MAX_SUMS = 2 << 20
MAX_ENTRIES = 8192
MAX_EXPANDED = 256 << 20
MAX_DESCRIPTOR = 1 << 20
VSCODE_CLIS = ("code", "code-insiders", "codium", "cursor", "windsurf")
# Directory-name prefixes of the JetBrains products that run plugins from the platform.
JB_PRODUCT = re.compile(
    r"^(IntelliJIdea|IdeaIC|PyCharm|PyCharmCE|WebStorm|GoLand|CLion|RustRover|PhpStorm|Rider|RubyMine|DataGrip|AndroidStudio)(\d{4}\.\d+)$"
)


class InstallError(Exception):
    """A check failed; the message is the whole explanation."""


@dataclass(frozen=True)
class Editor:
    kind: str  # "vscode" or "jetbrains"
    name: str
    target: str  # the command line (vscode) or the plugins directory (jetbrains)


@contextmanager
def regular_file(path: Path, limit: int) -> Iterator[BinaryIO]:
    before = path.lstat()
    if not stat.S_ISREG(before.st_mode) or before.st_size > limit:
        raise InstallError(f"invalid or oversized file: {path.name}")
    flags = (
        os.O_RDONLY
        | getattr(os, "O_NOFOLLOW", 0)
        | getattr(os, "O_NONBLOCK", 0)
        | getattr(os, "O_BINARY", 0)
    )
    with os.fdopen(os.open(path, flags), "rb") as stream:
        if not os.path.samestat(before, os.fstat(stream.fileno())):
            raise InstallError(f"file changed: {path.name}")
        yield stream


def validate_members(archive: zipfile.ZipFile) -> None:
    entries = archive.infolist()
    if len(entries) > MAX_ENTRIES or sum(entry.file_size for entry in entries) > MAX_EXPANDED:
        raise InstallError("archive exceeds the install limit")
    names = set()
    for entry in entries:
        name = entry.filename.rstrip("/")
        parts = name.split("/")
        if any(
            not part
            or part in (".", "..")
            or part.endswith((" ", "."))
            or PureWindowsPath(part).is_reserved()
            for part in parts
        ):
            raise InstallError("unsafe archive path")
        if (
            "\\" in name
            or ":" in name
            or name.casefold() in names
            or stat.S_ISLNK(entry.external_attr >> 16)
        ):
            raise InstallError("unsafe archive path")
        names.add(name.casefold())


def read_sums(release: Path) -> dict[str, str]:
    f = release / SUMS
    if not f.is_file():
        raise InstallError(f"{SUMS} is missing from {release.name}")
    out: dict[str, str] = {}
    with regular_file(f, MAX_SUMS) as stream:
        raw = stream.read(MAX_SUMS + 1)
    if len(raw) > MAX_SUMS:
        raise InstallError("checksum file exceeds the install limit")
    for line in raw.decode().splitlines():
        m = re.fullmatch(r"([0-9a-fA-F]{64})\s+\*?(\S+)", line.strip())
        if m:
            if m.group(2) in out:
                raise InstallError("duplicate checksum entry")
            out[m.group(2)] = m.group(1).lower()
    return out


def vsix_descriptor(path: Path) -> dict[str, str]:
    if not zipfile.is_zipfile(path):
        raise InstallError(f"{path.name} is not a zip")
    with zipfile.ZipFile(path) as zf:
        validate_members(zf)
        names = zf.namelist()
        for n in names:
            if n.startswith("/") or ".." in n.split("/"):
                raise InstallError(f"unsafe path {n!r} in {path.name}")
        if "extension/package.json" not in names or "extension.vsixmanifest" not in names:
            raise InstallError(
                f"{path.name} is not a vsix: extension/package.json or the manifest is missing"
            )
        if zf.getinfo("extension/package.json").file_size > MAX_DESCRIPTOR:
            raise InstallError("oversized extension descriptor")
        pkg = json.loads(zf.read("extension/package.json"))
    ident = f"{pkg.get('publisher', '')}.{pkg.get('name', '')}"
    if ident != EXT_ID:
        raise InstallError(f"{path.name} is the extension {ident!r}, expected {EXT_ID!r}")
    return {"id": ident, "version": str(pkg.get("version", ""))}


@dataclass(frozen=True)
class Release:
    version: str
    vsix: Path
    jetbrains: Path


def snapshot_archive(source: Path, target: Path, checksum: str | None) -> None:
    if checksum is None:
        raise InstallError(f"{source.name} has no line in {SUMS}")
    digest = hashlib.sha256()
    remaining = MAX_ARCHIVE
    with regular_file(source, remaining) as src, target.open("xb") as dst:
        while chunk := src.read(min(1 << 20, remaining + 1)):
            remaining -= len(chunk)
            if remaining < 0:
                raise InstallError("archive exceeds the install limit")
            digest.update(chunk)
            dst.write(chunk)
    if digest.hexdigest() != checksum:
        raise InstallError(f"{source.name} does not match its checksum")


def bounded_directory(directory: Path) -> list[Path]:
    entries = []
    with os.scandir(directory) as scan:
        for entry in scan:
            if len(entries) == MAX_ENTRIES:
                raise InstallError("directory exceeds the install limit")
            entries.append(Path(entry.path))
    return entries


def release_file(release: Path, pattern: str) -> Path:
    matches = (file for file in bounded_directory(release) if fnmatch.fnmatchcase(file.name, pattern))
    first = next(matches, None)
    if first is None or next(matches, None) is not None:
        raise InstallError(f"expected one {pattern}")
    return first


def checked_release(release: Path, scratch: Path) -> Release:
    if not release.is_dir():
        raise InstallError(f"{release} is not a directory")
    sums = read_sums(release)
    vsix = release_file(release, "ragon-*.vsix")
    archive = release_file(release, "ragon-jetbrains-*.zip")
    for file in (vsix, archive):
        snapshot_archive(file, scratch / file.name, sums.get(file.name))
    vsix, archive = scratch / vsix.name, scratch / archive.name
    with zipfile.ZipFile(archive) as plugin:
        validate_members(plugin)
        for name in plugin.namelist():
            if name.endswith(".jar"):
                with plugin.open(name) as stream, zipfile.ZipFile(stream) as jar:
                    validate_members(jar)
                    if (
                        "META-INF/plugin.xml" in jar.namelist()
                        and jar.getinfo("META-INF/plugin.xml").file_size > MAX_DESCRIPTOR
                    ):
                        raise InstallError("oversized plugin descriptor")
    v = vsix_descriptor(vsix)
    try:
        d = jp.verify_zip(archive)
    except jp.PackagingError as e:
        raise InstallError(f"{archive.name}: {e}") from None
    if v["version"] != d["version"]:
        raise InstallError(
            f"the vsix is {v['version']} and the JetBrains plugin is {d['version']}; a release holds one version"
        )
    return Release(v["version"], vsix, archive)


def verify_release(release: Path) -> Release:
    with tempfile.TemporaryDirectory() as work:
        checked = checked_release(release, Path(work))
        return Release(
            checked.version, release / checked.vsix.name, release / checked.jetbrains.name
        )


def find_editors(
    env: Mapping[str, str] | None = None,
    which: Callable[[str], str | None] = shutil.which,
    home: Path | None = None,
    platform: str | None = None,
) -> list[Editor]:
    env = os.environ if env is None else env
    home = home or Path.home()
    platform = platform or sys.platform
    found: list[Editor] = []
    for cli in VSCODE_CLIS:
        path = which(cli)
        if path:
            found.append(Editor("vscode", cli, path))
    data_root = None
    if platform == "darwin":
        roots = [home / "Library/Application Support/JetBrains"]
    elif platform.startswith("win"):
        appdata = env.get("APPDATA")
        roots = [Path(appdata) / "JetBrains"] if appdata else []
    else:
        data_root = Path(env.get("XDG_DATA_HOME") or home / ".local/share") / "JetBrains"
        config_root = Path(env.get("XDG_CONFIG_HOME") or home / ".config") / "JetBrains"
        roots = [data_root, config_root]
    seen: set[str] = set()
    for root in roots:
        if not root.is_dir():
            continue
        for d in sorted(bounded_directory(root)):
            m = JB_PRODUCT.match(d.name)
            if not (m and not d.is_symlink() and d.is_dir()) or d.name in seen:
                continue
            seen.add(d.name)
            # Linux and Windows keep plugins under <dir>/plugins; macOS keeps them in the same place of its support dir.
            found.append(Editor("jetbrains", d.name, str((data_root or root) / d.name / "plugins")))
    return found


Runner = Callable[[list[str]], int]


def _run(cmd: list[str]) -> int:
    return subprocess.run(cmd, check=False, stdin=subprocess.DEVNULL).returncode


def install_vscode(editor: Editor, rel: Release, run: Runner = _run) -> None:
    rc = run([editor.target, "--install-extension", str(rel.vsix), "--force"])
    if rc != 0:
        raise InstallError(f"{editor.name} --install-extension exited {rc}")


def owns_plugin(directory: Path) -> bool:
    lib = directory / "lib"
    if directory.is_symlink() or lib.is_symlink() or not lib.is_dir():
        return False
    ids = []
    for file in bounded_directory(lib):
        if file.suffix != ".jar":
            continue
        with regular_file(file, MAX_ARCHIVE) as stream, zipfile.ZipFile(stream) as jar:
            validate_members(jar)
            if "META-INF/plugin.xml" in jar.namelist():
                if jar.getinfo("META-INF/plugin.xml").file_size > MAX_DESCRIPTOR:
                    raise InstallError("oversized installed descriptor")
                ids.append(ElementTree.fromstring(jar.read("META-INF/plugin.xml")).findtext("id"))
    return ids == [jp.PLUGIN_ID]


@contextmanager
def plugin_directory(path: Path) -> Iterator[Path]:
    if not path.is_absolute() or path.resolve() != path:
        raise InstallError("unsafe plugin directory")
    path.mkdir(parents=True, exist_ok=True)
    if os.name == "posix" and Path("/proc/self/fd").is_dir():
        fd = os.open(path, os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            pinned = Path("/proc/self/fd") / str(fd)
            if pinned.resolve() != path:
                raise InstallError("plugin directory changed")
            yield pinned
        finally:
            os.close(fd)
    else:
        if path.resolve() != path:
            raise InstallError("plugin directory changed")
        yield path


def install_jetbrains(editor: Editor, rel: Release) -> Path:
    with plugin_directory(Path(editor.target)) as plugins:
        replace_plugin(plugins, rel)
    return Path(editor.target) / "ragon"


def replace_plugin(plugins: Path, rel: Release) -> None:
    dest = plugins / "ragon"
    lock = plugins / ".ragon-install.lock"
    lock.mkdir()
    try:
        stage = Path(tempfile.mkdtemp(prefix=".ragon-install-", dir=plugins))
        backup = stage / "previous"
        try:
            incoming = stage / "incoming"
            with zipfile.ZipFile(rel.jetbrains) as archive:
                validate_members(archive)
                top = archive.namelist()[0].split("/")[0]
                archive.extractall(incoming)
            if os.path.lexists(dest):
                dest.rename(backup)
            try:
                if os.path.lexists(backup) and not owns_plugin(backup):
                    raise InstallError("another plugin occupies the installation directory")
                (incoming / top).rename(dest)
            except BaseException:
                if os.path.lexists(backup):
                    backup.rename(dest)
                raise
            if backup.exists():
                shutil.rmtree(backup)
        finally:
            # Keep the backup when even the rollback rename failed.
            if not os.path.lexists(backup):
                shutil.rmtree(stage)
    finally:
        lock.rmdir()


def install(
    release: Path,
    editors: Iterable[Editor],
    ask: Callable[[str], bool],
    run: Runner = _run,
    out: Callable[[str], None] = print,
) -> list[str]:
    """Verify, then install into each editor `ask` accepts. Returns the names installed into."""
    with tempfile.TemporaryDirectory() as work:
        rel = checked_release(release, Path(work))
        done: list[str] = []
        for ed in editors:
            if not ask(f"Install Ragon {rel.version} into {ed.name}?"):
                out(f"skipped {ed.name}")
                continue
            try:
                if ed.kind == "vscode":
                    install_vscode(ed, rel, run)
                else:
                    install_jetbrains(ed, rel)
            except (InstallError, OSError, zipfile.BadZipFile, ElementTree.ParseError) as e:
                out(f"failed {ed.name}: {e}")
                continue
            out(f"installed into {ed.name}")
            done.append(ed.name)
        return done


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("find")
    for name in ("verify", "install"):
        s = sub.add_parser(name)
        s.add_argument(
            "release",
            type=Path,
            help="the release directory holding the vsix, the zip and SHA256SUMS",
        )
    s.add_argument("--yes", action="store_true", help="answer every question yes")
    a = p.parse_args(argv)
    try:
        if a.cmd == "find":
            for e in find_editors():
                print(f"{e.kind}\t{e.name}\t{e.target}")
            return 0
        if a.cmd == "verify":
            r = verify_release(a.release)
            print(f"ok {r.version}")
            return 0
        interactive = sys.stdin.isatty()

        def ask(q: str) -> bool:
            if a.yes:
                return True
            if not interactive:
                return False  # no one to answer: the safe answer is no
            return input(f"{q} [y/N] ").strip().lower() in ("y", "yes")

        eds = find_editors()
        if not eds:
            print("no editor found")
            return 0
        failed: list[str] = []
        install(
            a.release,
            eds,
            ask,
            out=lambda m: (failed.append(m) if m.startswith("failed") else None) or print(m),
        )
        return 1 if failed else 0
    except (InstallError, OSError, ValueError, zipfile.BadZipFile, ElementTree.ParseError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
