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
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Iterable, Mapping

sys.path.insert(0, str(Path(__file__).resolve().parent))
import jetbrains_package as jp  # noqa: E402

EXT_ID = "dreamference.ragon"
SUMS = "SHA256SUMS"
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


def sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_sums(release: Path) -> dict[str, str]:
    f = release / SUMS
    if not f.is_file():
        raise InstallError(f"{SUMS} is missing from {release.name}")
    out: dict[str, str] = {}
    for line in f.read_text().splitlines():
        m = re.fullmatch(r"([0-9a-fA-F]{64})\s+\*?(\S+)", line.strip())
        if m:
            out[m.group(2)] = m.group(1).lower()
    return out


def vsix_descriptor(path: Path) -> dict[str, str]:
    if not zipfile.is_zipfile(path):
        raise InstallError(f"{path.name} is not a zip")
    with zipfile.ZipFile(path) as zf:
        names = zf.namelist()
        for n in names:
            if n.startswith("/") or ".." in n.split("/"):
                raise InstallError(f"unsafe path {n!r} in {path.name}")
        if "extension/package.json" not in names or "extension.vsixmanifest" not in names:
            raise InstallError(f"{path.name} is not a vsix: extension/package.json or the manifest is missing")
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


def verify_release(release: Path) -> Release:
    """Check the directory; raise InstallError before anything is installed."""
    if not release.is_dir():
        raise InstallError(f"{release} is not a directory")
    sums = read_sums(release)
    vsix = sorted(release.glob("ragon-*.vsix"))
    zips = sorted(release.glob("ragon-jetbrains-*.zip"))
    if len(vsix) != 1 or len(zips) != 1:
        raise InstallError(f"expected one ragon-*.vsix and one ragon-jetbrains-*.zip, found {len(vsix)} and {len(zips)}")
    for f in (vsix[0], zips[0]):
        want = sums.get(f.name)
        if want is None:
            raise InstallError(f"{f.name} has no line in {SUMS}")
        if sha256_of(f) != want:
            raise InstallError(f"{f.name} does not match its checksum")
    v = vsix_descriptor(vsix[0])
    try:
        d = jp.verify_zip(zips[0])
    except jp.PackagingError as e:
        raise InstallError(f"{zips[0].name}: {e}") from None
    if v["version"] != d["version"]:
        raise InstallError(f"the vsix is {v['version']} and the JetBrains plugin is {d['version']}; a release holds one version")
    return Release(v["version"], vsix[0], zips[0])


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
    if platform == "darwin":
        roots = [home / "Library/Application Support/JetBrains"]
    elif platform.startswith("win"):
        appdata = env.get("APPDATA")
        roots = [Path(appdata) / "JetBrains"] if appdata else []
    else:
        roots = [Path(env["XDG_DATA_HOME"]) / "JetBrains"] if env.get("XDG_DATA_HOME") else []
        roots += [home / ".local/share/JetBrains", home / ".config/JetBrains"]
    seen: set[str] = set()
    for root in roots:
        if not root.is_dir():
            continue
        for d in sorted(root.iterdir()):
            m = JB_PRODUCT.match(d.name)
            if not (m and d.is_dir()) or d.name in seen:
                continue
            seen.add(d.name)
            # Linux and Windows keep plugins under <dir>/plugins; macOS keeps them in the same place of its support dir.
            found.append(Editor("jetbrains", d.name, str(d / "plugins")))
    return found


Runner = Callable[[list[str]], int]


def _run(cmd: list[str]) -> int:
    return subprocess.run(cmd, check=False, stdin=subprocess.DEVNULL).returncode


def install_vscode(editor: Editor, rel: Release, run: Runner = _run) -> None:
    rc = run([editor.target, "--install-extension", str(rel.vsix), "--force"])
    if rc != 0:
        raise InstallError(f"{editor.name} --install-extension exited {rc}")


def install_jetbrains(editor: Editor, rel: Release) -> Path:
    plugins = Path(editor.target)
    with zipfile.ZipFile(rel.jetbrains) as zf:
        top = sorted({n.split("/", 1)[0] for n in zf.namelist() if n})[0]
        dest = plugins / top
        staging = plugins / f".{top}.new"
        if staging.exists():
            shutil.rmtree(staging)
        staging.mkdir(parents=True)
        try:
            zf.extractall(staging)
            if dest.exists():
                shutil.rmtree(dest)
            (staging / top).rename(dest)
        finally:
            shutil.rmtree(staging, ignore_errors=True)
    return dest


def install(
    release: Path,
    editors: Iterable[Editor],
    ask: Callable[[str], bool],
    run: Runner = _run,
    out: Callable[[str], None] = print,
) -> list[str]:
    """Verify, then install into each editor `ask` accepts. Returns the names installed into."""
    rel = verify_release(release)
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
        except (InstallError, OSError, zipfile.BadZipFile) as e:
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
        s.add_argument("release", type=Path, help="the release directory holding the vsix, the zip and SHA256SUMS")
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
        install(a.release, eds, ask, out=lambda m: (failed.append(m) if m.startswith('failed') else None) or print(m))
        return 1 if failed else 0
    except InstallError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
