#!/usr/bin/env python3
"""Build ``ragon-desk-<target>.tar.zst``, the desk environment of one client target.

The layout is the one ``ragon-rs/desk-env/README.md`` describes: ``bin/``,
``python/``, ``extra/``, ``node/``, ``.conversion.lock`` and
``THIRD_PARTY_NOTICES.md``. Every input is pinned by SHA-256 under
``ragon-rs/desk-env/pins/``; the licence and pin gate runs before anything is
fetched or assembled and fails closed.

Network access is only the pinned downloads (CPython, Node, the wheels through
pip and the npm lockfile). With ``--offline-dir`` nothing is fetched: the
directory holds each archive and wheel under the name of its SHA-256, a
``node_modules`` folder and, for Windows, a built ``desk-tool-win.exe``. The
unit tests build whole archives that way.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path
from typing import BinaryIO, Final

REPO_ROOT: Final[Path] = Path(__file__).resolve().parents[1]
DESK_ENV: Final[Path] = REPO_ROOT / "ragon-rs" / "desk-env"
TARGETS: Final[tuple[str, ...]] = (
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
)
WINDOWS: Final[str] = "x86_64-pc-windows-msvc"
WINDOWS_COMMANDS: Final[tuple[str, ...]] = (
    "python3",
    "python",
    "pip",
    "uv",
    "soffice",
    "pdftoppm",
    "pdftocairo",
    "pdfinfo",
    "pdftotext",
    "node",
    "npm",
    "npx",
)
PERMISSIVE: Final[frozenset[str]] = frozenset(
    {
        "0BSD",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "CC0-1.0",
        "ISC",
        "LicenseRef-Matplotlib",
        "MIT",
        "MIT-0",
        "MIT-CMU",
        "PSF-2.0",
        "Zlib",
    }
)
APPROVED_STATUSES: Final[frozenset[str]] = frozenset({"clear", "approved_exception"})
REQUIREMENT: Final[re.Pattern[str]] = re.compile(
    r"(?P<name>[a-z0-9]+(?:-[a-z0-9]+)*)==(?P<version>[0-9][a-zA-Z0-9.!+]*)"
    r" --hash=sha256:(?P<digest>[a-f0-9]{64}) # license: (?P<license>\S.+)"
)
SHA256: Final[re.Pattern[str]] = re.compile(r"[a-f0-9]{64}")
MACOS_FLOOR: Final[tuple[int, int, int]] = (12, 0, 0)
WHEEL_PLATFORMS: Final[dict[str, tuple[str, ...]]] = {
    "aarch64-apple-darwin": tuple(f"macosx_{m}_0_arm64" for m in range(11, MACOS_FLOOR[0] + 1)),
    "x86_64-apple-darwin": (
        "macosx_10_9_x86_64",
        "macosx_10_13_x86_64",
        "macosx_10_15_x86_64",
        *(f"macosx_{m}_0_x86_64" for m in range(11, MACOS_FLOOR[0] + 1)),
    ),
    "aarch64-unknown-linux-gnu": (
        "manylinux2014_aarch64",
        "manylinux_2_17_aarch64",
        "manylinux_2_28_aarch64",
        "manylinux_2_34_aarch64",
    ),
    "x86_64-unknown-linux-gnu": (
        "manylinux2014_x86_64",
        "manylinux_2_17_x86_64",
        "manylinux_2_28_x86_64",
        "manylinux_2_34_x86_64",
    ),
    WINDOWS: ("win_amd64",),
}
NPM_PLATFORMS: Final[dict[str, tuple[str, str, str | None]]] = {
    "aarch64-apple-darwin": ("darwin", "arm64", None),
    "x86_64-apple-darwin": ("darwin", "x64", None),
    "aarch64-unknown-linux-gnu": ("linux", "arm64", "glibc"),
    "x86_64-unknown-linux-gnu": ("linux", "x64", "glibc"),
    WINDOWS: ("win32", "x64", None),
}
EPOCH: Final[int] = 1_764_547_200  # 2025-12-01, the pinned CPython release
CPYTHON_LICENSE: Final[str] = "PSF-2.0"
NODE_LICENSE: Final[str] = "MIT"
EXCEPTION_STATUS: Final[str] = "approved_exception"
REVIEWED_WHEELS: Final[frozenset[str]] = frozenset({"numpy", "reportlab"})
PIP_REMOVALS: Final[tuple[str, ...]] = ("pip", "ensurepip")
# Microsoft's runtime, shipped beside each native addon of the Windows bundle. Never committed: the
# folder named by this variable is filled from an installed Visual Studio toolset (desk-bundles.yml).
WINDOWS_CRT_VARIABLE: Final[str] = "RAGON_DESK_WINDOWS_CRT"
WINDOWS_CRT: Final[tuple[str, ...]] = ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll")
WINDOWS_CRT_LICENSE: Final[str] = "MICROSOFT-VC-RUNTIME-LICENSE.txt"
LICENSE_NAMES: Final[re.Pattern[str]] = re.compile(r"(licen[sc]e|notice|copying)", re.IGNORECASE)


class GateError(RuntimeError):
    """Raised when a pin, checksum or licence check fails; the build stops."""


def sha256_file(path: Path) -> str:
    """Return the SHA-256 hex digest of a file."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def _check_license(expression: str, where: str) -> None:
    identifiers = re.split(r" (?:AND|OR) ", expression.removeprefix("(").removesuffix(")"))
    if not set(identifiers) <= PERMISSIVE:
        raise GateError(f"{where}: licence {expression!r} is not permissive")


def _check_runtimes(pins: Path, target: str) -> None:
    """Require a valid https URL and SHA-256 for ``target`` in both runtime manifests."""
    for name, license_id in (("cpython.json", CPYTHON_LICENSE), ("node.json", NODE_LICENSE)):
        runtime = json.loads((pins / name).read_text(encoding="utf-8"))
        entry = runtime["archives"].get(target)
        if entry is None or not SHA256.fullmatch(entry.get("sha256", "")):
            raise GateError(f"{name}: no valid SHA-256 for {target}")
        if not str(entry["url"]).startswith("https://"):
            raise GateError(f"{name}: {target} is not an https URL")
        if runtime["license"] != license_id:
            raise GateError(f"{name}: the runtime licence must be {license_id}")


def _check_wheel(match: re.Match[str], reviews: dict[str, dict[str, str]], notices: str) -> None:
    """Apply the licence and review gate to one wheel pin."""
    name, digest = match["name"], match["digest"]
    _check_license(match["license"], name)
    review = reviews.get(digest)
    if review is None:
        if name in REVIEWED_WHEELS:
            raise GateError(f"{name}: wheel {digest} has no licence review")
        return
    if review["release_status"] not in APPROVED_STATUSES:
        raise GateError(f"{name}: wheel {digest} is {review['release_status']}")
    if review["release_status"] == EXCEPTION_STATUS and digest not in notices:
        raise GateError(f"{name}: exception for {digest} is not in the notices")


def check_gate(pins: Path, target: str) -> list[dict[str, str]]:
    """Fail closed unless every pin and licence record of ``target`` is in order.

    Args:
        pins: The pins directory.
        target: One of ``TARGETS``.

    Returns:
        The wheel requirements (name, version, digest) of the target, sorted by name.
    """
    if target not in TARGETS:
        raise GateError(f"unknown target {target}")
    _check_runtimes(pins, target)
    notices_file = pins / "THIRD_PARTY_NOTICES.md"
    if not notices_file.is_file():
        raise GateError("THIRD_PARTY_NOTICES.md is missing")
    notices = " ".join(notices_file.read_text(encoding="utf-8").replace("`", "").split())
    reviews = json.loads((pins / "wheel-bundles.json").read_text(encoding="utf-8"))
    for digest, review in reviews.items():
        if review["release_status"] not in APPROVED_STATUSES:
            raise GateError(f"wheel review {digest} is {review['release_status']}")
    wheels: dict[str, dict[str, str]] = {}
    for line in (pins / f"python-{target}.txt").read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        match = REQUIREMENT.fullmatch(line)
        if match is None:
            raise GateError(f"python-{target}.txt: malformed pin {line!r}")
        if match["name"] in wheels:
            raise GateError(f"python-{target}.txt: {match['name']} pinned twice")
        _check_wheel(match, reviews, notices)
        wheels[match["name"]] = {k: match[k] for k in ("name", "version", "digest")}
    if not wheels:
        raise GateError(f"python-{target}.txt pins no wheels")
    return [wheels[name] for name in sorted(wheels)]


class Source:
    """Where verified inputs come from: the network, or an offline directory of fixtures."""

    def __init__(self, offline_dir: Path | None, cache: Path) -> None:
        """Remember the offline directory (if any) and the download cache."""
        self.offline_dir = offline_dir
        self.cache = cache
        cache.mkdir(parents=True, exist_ok=True)

    def archive(self, url: str, digest: str) -> Path:
        """Return a local file whose SHA-256 is ``digest``, fetching it unless offline."""
        if self.offline_dir is not None:
            path = self.offline_dir / digest
            if not path.is_file():
                raise GateError(f"offline directory has no file {digest}")
        else:
            path = self.cache / digest
            if not path.is_file():
                partial = path.with_suffix(".part")
                with (
                    urllib.request.urlopen(url, timeout=300) as response,
                    partial.open("wb") as out,
                ):
                    shutil.copyfileobj(response, out)
                partial.replace(path)
        actual = sha256_file(path)
        if actual != digest:
            if self.offline_dir is None:
                path.unlink(missing_ok=True)
            raise GateError(f"checksum mismatch for {url}: expected {digest}, got {actual}")
        return path


def _safe_join(root: Path, name: str) -> Path:
    destination = (root / name).resolve()
    if root.resolve() not in destination.parents and destination != root.resolve():
        raise GateError(f"archive member {name!r} leaves the extraction folder")
    return destination


def _extract_zip(archive: Path, into: Path, strip: int) -> None:
    with zipfile.ZipFile(archive) as bundle:
        for info in bundle.infolist():
            parts = Path(info.filename).parts[strip:]
            if not parts:
                continue
            target = _safe_join(into, "/".join(parts))
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            with bundle.open(info) as source, target.open("wb") as out:
                shutil.copyfileobj(source, out)


def _extract_member(
    bundle: tarfile.TarFile, member: tarfile.TarInfo, into: Path, strip: int
) -> None:
    parts = Path(member.name).parts[strip:]
    if not parts:
        return
    target = _safe_join(into, "/".join(parts))
    if member.isdir():
        target.mkdir(parents=True, exist_ok=True)
        return
    if not (member.issym() or member.islnk() or member.isfile()):
        raise GateError(f"unsupported member {member.name}")
    target.parent.mkdir(parents=True, exist_ok=True)
    if member.issym():
        if Path(member.linkname).is_absolute():
            raise GateError(f"unsafe link {member.name} -> {member.linkname}")
        _safe_join(
            into, os.path.relpath(os.path.normpath(target.parent / member.linkname), into.resolve())
        )
        target.unlink(missing_ok=True)
        target.symlink_to(member.linkname)
    elif member.islnk():
        shutil.copy2(_safe_join(into, "/".join(Path(member.linkname).parts[strip:])), target)
    else:
        source = bundle.extractfile(member)
        if source is None:
            raise GateError(f"unreadable member {member.name}")
        with source, target.open("wb") as out:
            shutil.copyfileobj(source, out)
        target.chmod(0o755 if member.mode & stat.S_IXUSR else 0o644)


def extract_archive(archive: Path, into: Path, strip: int = 1) -> None:
    """Extract a ``.tar.*`` or ``.zip`` archive, dropping ``strip`` leading path parts.

    Members that would leave ``into``, device files and absolute links are refused.
    """
    into.mkdir(parents=True, exist_ok=True)
    if zipfile.is_zipfile(archive):
        _extract_zip(archive, into, strip)
        return
    with tarfile.open(archive) as bundle:
        for member in bundle:
            _extract_member(bundle, member, into, strip)


def site_packages(python: Path, target: str) -> Path:
    """Return the runtime's site-packages directory."""
    if target == WINDOWS:
        return python / "Lib" / "site-packages"
    matches = sorted((python / "lib").glob("python3.*/site-packages"))
    if not matches:
        raise GateError("the CPython archive has no lib/python3.*/site-packages")
    return matches[0]


def strip_pip(python: Path, target: str) -> None:
    """Remove the runtime's build-time pip and ensurepip (desk-env/README.md)."""
    packages = site_packages(python, target)
    stdlib = packages.parent
    victims = [stdlib / "ensurepip"]
    victims += [p for p in packages.glob("pip") if p.exists()]
    victims += list(packages.glob("pip-*.dist-info"))
    scripts = python / ("Scripts" if target == WINDOWS else "bin")
    victims += list(scripts.glob("pip*"))
    for victim in victims:
        if victim.is_dir() and not victim.is_symlink():
            shutil.rmtree(victim)
        else:
            victim.unlink(missing_ok=True)


def download_wheels(
    source: Source, wheels: list[dict[str, str]], pins: Path, target: str, into: Path
) -> list[Path]:
    """Fetch every pinned wheel and verify its hash, with pip unless offline."""
    into.mkdir(parents=True, exist_ok=True)
    if source.offline_dir is None:
        command = [
            sys.executable,
            "-m",
            "pip",
            "download",
            "--require-hashes",
            "--only-binary=:all:",
        ]
        command += [
            "--no-deps",
            "--python-version",
            "3.12",
            "--implementation",
            "cp",
            "--abi",
            "cp312",
        ]
        for platform in WHEEL_PLATFORMS[target]:
            command += ["--platform", platform]
        command += ["--dest", str(into), "--requirement", str(pins / f"python-{target}.txt")]
        subprocess.run(command, check=True)
        found = {sha256_file(path): path for path in into.glob("*.whl")}
    else:
        found = {}
        for wheel in wheels:
            path = source.offline_dir / wheel["digest"]
            if not path.is_file():
                raise GateError(f"offline directory has no wheel {wheel['name']}")
            found[sha256_file(path)] = path
    paths = []
    for wheel in wheels:
        if wheel["digest"] not in found:
            raise GateError(
                f"wheel {wheel['name']} {wheel['version']} is missing or its hash differs"
            )
        paths.append(found[wheel["digest"]])
    return paths


def _wheel_destination(filename: str) -> str | None:
    """Map a wheel member to its site-packages path; ``None`` for scripts and other data."""
    head, _, rest = filename.partition("/")
    if not head.endswith(".data"):
        return filename
    kind, _, name = rest.partition("/")
    return name if kind in {"purelib", "platlib"} and name else None


def install_wheel(wheel: Path, packages: Path) -> None:
    """Unpack a wheel into ``packages`` as ``pip install --no-deps`` would, no scripts."""
    with zipfile.ZipFile(wheel) as bundle:
        heads = {n.split("/")[0] for n in bundle.namelist()}
        dist_info = next((h for h in sorted(heads) if h.endswith(".dist-info")), None)
        if dist_info is None:
            raise GateError(f"{wheel.name} has no .dist-info")
        for info in bundle.infolist():
            name = _wheel_destination(info.filename)
            if info.is_dir() or name is None:
                continue
            destination = _safe_join(packages, name)
            destination.parent.mkdir(parents=True, exist_ok=True)
            with bundle.open(info) as source, destination.open("wb") as out:
                shutil.copyfileobj(source, out)
            destination.chmod(0o755 if (info.external_attr >> 16) & stat.S_IXUSR else 0o644)
        (packages / dist_info / "INSTALLER").write_text("ragon-desk\n", encoding="utf-8")


def install_node_modules(source: Source, pins: Path, target: str, node: Path, work: Path) -> None:
    """Install the pinned Node packages with ``npm ci --ignore-scripts`` into ``node/node_modules``."""
    if source.offline_dir is not None:
        fixture = source.offline_dir / "node_modules"
        if not fixture.is_dir():
            raise GateError("offline directory has no node_modules")
        shutil.copytree(fixture, work / "node_modules", symlinks=True)
    else:
        work.mkdir(parents=True, exist_ok=True)
        for name in ("package.json", "package-lock.json"):
            shutil.copy2(pins / name, work / name)
        operating_system, cpu, libc = NPM_PLATFORMS[target]
        env = {**os.environ, "npm_config_os": operating_system, "npm_config_cpu": cpu}
        if libc:
            env["npm_config_libc"] = libc
        command = ["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"]
        subprocess.run(command, cwd=work, env=env, check=True)
    # The Windows Node archive already contains node_modules/npm.
    modules = node / "node_modules"
    modules.mkdir(exist_ok=True)
    for package in (work / "node_modules").iterdir():
        destination = modules / package.name
        if destination.exists() or destination.is_symlink():
            raise GateError(f"npm package conflicts with a runtime entry: {package.name}")
        shutil.move(str(package), str(destination))
    _no_links_for_windows(modules, target)


def _no_links_for_windows(modules: Path, target: str) -> None:
    """Make the Windows bundle carry no symlink: a stock Windows account may not create one.

    npm links ``node_modules/.bin`` by the builder's platform (Linux), not the target's. The
    ``.bin`` folder is only a convenience for ``npx``-style launches; the desk runs the package
    entry scripts by path, so for Windows it is dropped. Any other link left is a build error.
    """
    if target != WINDOWS:
        return
    for bin_dir in modules.rglob(".bin"):
        if bin_dir.parent.name == modules.name and not bin_dir.is_symlink() and bin_dir.is_dir():
            shutil.rmtree(bin_dir)
    links = sorted(p.relative_to(modules).as_posix() for p in modules.rglob("*") if p.is_symlink())
    if links:
        raise GateError(f"the Windows bundle would carry links: {', '.join(links[:5])}")


def build_windows_tool(source: Source, out: Path, compiler: str) -> None:
    """Provide ``desk-tool-win.exe``: the prebuilt fixture offline, else the C source compiled."""
    if source.offline_dir is not None:
        shutil.copy2(source.offline_dir / "desk-tool-win.exe", out)
        return
    if shutil.which(compiler) is None:
        raise GateError(f"the Windows tool compiler {compiler} is not installed")
    command = [
        compiler,
        "-municode",
        "-static",
        "-O2",
        "-Wall",
        "-o",
        str(out),
        str(DESK_ENV / "bin" / "desk-tool-win.c"),
    ]
    subprocess.run(command, check=True)


def assemble_bin(root: Path, target: str, source: Source, compiler: str) -> None:
    """Copy ``bin/``: POSIX launchers and symlinks, or the Windows executables and modules."""
    bin_dir = root / "bin"
    origin = DESK_ENV / "bin"
    if target != WINDOWS:
        shutil.copytree(
            origin,
            bin_dir,
            symlinks=True,
            ignore=shutil.ignore_patterns("desk-tool-win.c", "__pycache__"),
        )
        return
    bin_dir.mkdir()
    for module in sorted(origin.glob("*.py")):
        shutil.copy2(module, bin_dir / module.name)
    binary = bin_dir / "python3.exe"
    build_windows_tool(source, binary, compiler)
    for command in WINDOWS_COMMANDS[1:]:
        shutil.copy2(binary, bin_dir / f"{command}.exe")


def ship_windows_crt(node: Path, source: Source) -> None:
    """Put the Visual C++ runtime and its licence text beside every native addon.

    Node loads an addon with the addon's folder in place of the program's in the DLL search, so a
    copy beside ``node.exe`` would not be found.
    """
    addons = sorted({path.parent for path in (node / "node_modules").rglob("*.node")})
    if not addons:
        return
    if source.offline_dir is not None:
        runtime = source.offline_dir / "windows-crt"
    elif os.environ.get(WINDOWS_CRT_VARIABLE):
        runtime = Path(os.environ[WINDOWS_CRT_VARIABLE])
    else:
        raise GateError(f"{WINDOWS_CRT_VARIABLE} names no folder with the Visual C++ runtime")
    missing = [name for name in (*WINDOWS_CRT, "VERSION.txt") if not (runtime / name).is_file()]
    if missing:
        raise GateError(f"the Visual C++ runtime folder lacks {', '.join(missing)}")
    record = (runtime / "VERSION.txt").read_text(encoding="utf-8-sig")
    for name in WINDOWS_CRT:
        line = next((x.split() for x in record.splitlines() if x.startswith(f"{name} ")), [""])
        if line[-1] != sha256_file(runtime / name):
            raise GateError(f"{name} does not match the SHA-256 recorded in VERSION.txt")
    licence = (DESK_ENV / "windows-crt-licence.txt").read_text(encoding="utf-8") + record
    for folder in addons:
        for name in WINDOWS_CRT:
            shutil.copyfile(runtime / name, folder / name)
        (folder / WINDOWS_CRT_LICENSE).write_text(licence, encoding="utf-8")


def license_texts(root: Path) -> str:
    """Collect the upstream licence files of the runtimes and npm packages."""
    parts = ["\n## Upstream licence texts\n"]
    seen: dict[str, list[str]] = {}
    candidates = [root / "python", root / "node"]
    candidates += sorted(
        path for path in (root / "node" / "node_modules").glob("*") if path.is_dir()
    )
    candidates += sorted((root / "node" / "node_modules").glob("@*/*"))
    for folder in candidates:
        for file in sorted(folder.glob("*")):
            if file.is_file() and LICENSE_NAMES.search(file.name) and file.stat().st_size < 1 << 20:
                text = file.read_text(encoding="utf-8", errors="replace").strip()
                seen.setdefault(text, []).append(str(file.relative_to(root)).replace(os.sep, "/"))
    for text, names in sorted(seen.items(), key=lambda item: item[1]):
        parts.append(f"\n### {', '.join(names)}\n\n```text\n{text}\n```\n")
    if (root / "node" / "node_modules" / "jszip").is_dir():
        parts.append("\n`jszip` is dual-licensed; Ragon uses it under its MIT option.\n")
    return "".join(parts)


def verify_layout(root: Path, target: str) -> None:
    """Check the assembled tree against the layout the shims expect."""
    posix = target != WINDOWS
    required = [
        "bin",
        "extra",
        ".conversion.lock",
        "THIRD_PARTY_NOTICES.md",
        "python/bin/python3" if posix else "python/python.exe",
        "node/bin/node" if posix else "node/node.exe",
        "node/node_modules",
    ]
    for name in required:
        if not (root / name).exists():
            raise GateError(f"assembled bundle lacks {name}")
    packages = site_packages(root / "python", target)
    if not any(packages.glob("*.dist-info")):
        raise GateError("no wheel is installed")
    for left in PIP_REMOVALS:
        if (packages / left).exists() or (packages.parent / left).exists():
            raise GateError(f"{left} was not removed from the runtime")
    for command in WINDOWS_COMMANDS:
        launcher = root / "bin" / (command if posix else f"{command}.exe")
        if not (launcher.exists() or launcher.is_symlink()):
            raise GateError(f"bin/{command} is missing")


# Mach-O uses either byte order and may contain several architecture slices.
# Read headers directly because the release cross-builds macOS archives on Linux.
MACHO_MAGIC: Final[dict[bytes, tuple[str, int]]] = {
    b"\xce\xfa\xed\xfe": ("<", 28),
    b"\xcf\xfa\xed\xfe": ("<", 32),
    b"\xfe\xed\xfa\xce": (">", 28),
    b"\xfe\xed\xfa\xcf": (">", 32),
}
FAT_MAGIC: Final[dict[bytes, str]] = {
    b"\xca\xfe\xba\xbe": ">IIIII",
    b"\xca\xfe\xba\xbf": ">IIQQII",
    b"\xbe\xba\xfe\xca": "<IIIII",
    b"\xbf\xba\xfe\xca": "<IIQQII",
}
MACHO_MAGIC_SIZE: Final[int] = 4
LOAD_COMMAND_HEADER_SIZE: Final[int] = 8
BUILD_VERSION_SIZE: Final[int] = 24
VERSION_MIN_SIZE: Final[int] = 16
LC_BUILD_VERSION: Final[int] = 0x32
LC_VERSION_MIN_MACOSX: Final[int] = 0x24
PLATFORM_MACOS: Final[int] = 1


def _macho_slices(handle: BinaryIO, size: int) -> list[tuple[int, int]]:
    """Locate thin or universal Mach-O slices, or return no slices for ordinary files."""
    magic = handle.read(MACHO_MAGIC_SIZE)
    if magic in MACHO_MAGIC:
        return [(0, size)]
    if magic not in FAT_MAGIC:
        return []
    record = struct.Struct(FAT_MAGIC[magic])
    (count,) = struct.unpack(f"{record.format[0]}I", handle.read(4))
    table_end = 8 + count * record.size
    if not count or table_end > size:
        raise GateError("invalid universal Mach-O architecture table")
    slices = []
    for _ in range(count):
        _, _, offset, length, *_ = record.unpack(handle.read(record.size))
        if offset < table_end or length < MACHO_MAGIC_SIZE or offset + length > size:
            raise GateError("invalid universal Mach-O slice range")
        slices.append((offset, length))
    return slices


def _command_minos(handle: BinaryIO, endian: str, command: int, length: int) -> int | None:
    """Read the deployment target from a macOS version load command."""
    if command == LC_BUILD_VERSION:
        if length < BUILD_VERSION_SIZE:
            raise GateError("truncated LC_BUILD_VERSION")
        platform, version = struct.unpack(f"{endian}II", handle.read(8))
        if platform != PLATFORM_MACOS:
            raise GateError(f"Mach-O platform {platform} is not macOS")
        return version
    if command == LC_VERSION_MIN_MACOSX:
        if length < VERSION_MIN_SIZE:
            raise GateError("truncated LC_VERSION_MIN_MACOSX")
        (version,) = struct.unpack(f"{endian}I", handle.read(4))
        return version
    return None


def _macho_minos(handle: BinaryIO, offset: int, size: int) -> int:
    """Return one slice's encoded macOS deployment target."""
    handle.seek(offset)
    magic = handle.read(MACHO_MAGIC_SIZE)
    if magic not in MACHO_MAGIC:
        raise GateError("invalid Mach-O slice magic")
    endian, header_size = MACHO_MAGIC[magic]
    if size < header_size:
        raise GateError("truncated Mach-O header")
    _, _, _, count, command_bytes = struct.unpack(f"{endian}5I", handle.read(20))
    position = offset + header_size
    end = position + command_bytes
    if end > offset + size:
        raise GateError("truncated Mach-O load commands")
    versions = []
    for _ in range(count):
        handle.seek(position)
        command, length = struct.unpack(f"{endian}II", handle.read(LOAD_COMMAND_HEADER_SIZE))
        if length < LOAD_COMMAND_HEADER_SIZE or position + length > end:
            raise GateError("invalid Mach-O load command size")
        version = _command_minos(handle, endian, command, length)
        if version is not None:
            versions.append(version)
        position += length
    if not versions or not all(versions):
        raise GateError("Mach-O slice has no macOS deployment target")
    return max(versions)


def _check_macho_file(path: Path) -> bool:
    """Check all slices in a file and report whether it is Mach-O."""
    with path.open("rb") as handle:
        slices = _macho_slices(handle, path.stat().st_size)
        for offset, size in slices:
            encoded = _macho_minos(handle, offset, size)
            version = (encoded >> 16, (encoded >> 8) & 0xFF, encoded & 0xFF)
            if version > MACOS_FLOOR:
                actual = ".".join(map(str, version))
                floor = ".".join(map(str, MACOS_FLOOR))
                raise GateError(f"Mach-O requires macOS {actual}; bundle floor is {floor}")
    return bool(slices)


def verify_macos_floor(root: Path) -> int:
    """Check every Mach-O slice in the bundle and return the number of Mach-O files."""
    found = 0
    for path in sorted(root.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        try:
            found += _check_macho_file(path)
        except (GateError, struct.error) as error:
            raise GateError(f"{path.relative_to(root)}: {error}") from error
    if not found:
        raise GateError("no Mach-O files found in Mac desk bundle")
    return found


def stage_bundle(target: str, pins: Path, source: Source, work: Path, compiler: str) -> Path:
    """Assemble the bundle tree of ``target`` under ``work`` and return its root."""
    wheels = check_gate(pins, target)
    root = work / "desk"
    root.mkdir(parents=True)
    runtime = json.loads((pins / "cpython.json").read_text(encoding="utf-8"))["archives"][target]
    extract_archive(source.archive(runtime["url"], runtime["sha256"]), root / "python")
    strip_pip(root / "python", target)
    paths = download_wheels(source, wheels, pins, target, work / "wheels")
    packages = site_packages(root / "python", target)
    for wheel in paths:
        install_wheel(wheel, packages)
    node = json.loads((pins / "node.json").read_text(encoding="utf-8"))["archives"][target]
    extract_archive(source.archive(node["url"], node["sha256"]), root / "node")
    install_node_modules(source, pins, target, root / "node", work / "npm")
    if target == WINDOWS:
        ship_windows_crt(root / "node", source)
    assemble_bin(root, target, source, compiler)
    (root / "extra").mkdir()
    (root / ".conversion.lock").write_bytes(b"")
    notices = (pins / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8")
    (root / "THIRD_PARTY_NOTICES.md").write_text(notices + license_texts(root), encoding="utf-8")
    verify_layout(root, target)
    if target.endswith("-apple-darwin"):
        verify_macos_floor(root)
    return root


def _tar_info(path: Path, root: Path) -> tarfile.TarInfo:
    """Describe one entry with the fixed owner, mtime and normalised mode."""
    info = tarfile.TarInfo(path.relative_to(root).as_posix())
    info.mtime, info.uid, info.gid, info.uname, info.gname = EPOCH, 0, 0, "", ""
    if path.is_symlink():
        info.type, info.linkname, info.mode = tarfile.SYMTYPE, str(path.readlink()), 0o777
    elif path.is_dir():
        info.type, info.mode = tarfile.DIRTYPE, 0o755
    else:
        info.size = path.stat().st_size
        info.mode = 0o755 if path.stat().st_mode & stat.S_IXUSR else 0o644
    return info


def write_tar(root: Path, destination: Path) -> None:
    """Write a deterministic tar of ``root``: sorted, root-owned, fixed mtime, normalised modes."""
    entries = sorted(root.rglob("*"), key=lambda path: path.relative_to(root).as_posix())
    with tarfile.open(destination, "w", format=tarfile.GNU_FORMAT) as archive:
        for path in entries:
            info = _tar_info(path, root)
            handle = path.open("rb") if info.isreg() else None
            archive.addfile(info, handle)
            if handle is not None:
                handle.close()


def compress(tar: Path, destination: Path) -> None:
    """Compress with zstd, single-threaded so the output is reproducible."""
    command = ["zstd", "-19", "-T1", "-q", "-f", "-o", str(destination), str(tar)]
    subprocess.run(command, check=True)


def build(
    target: str,
    out: Path,
    pins: Path,
    offline_dir: Path | None,
    compiler: str,
    append_to: Path | None,
) -> Path:
    """Build the archive and its checksum line; return the archive path."""
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ragon-desk-") as scratch:
        work = Path(scratch)
        cache = Path(os.environ.get("RAGON_DESK_CACHE", work / "cache"))
        root = stage_bundle(target, pins, Source(offline_dir, cache), work / "stage", compiler)
        tar = work / "bundle.tar"
        write_tar(root, tar)
        archive = out / f"ragon-desk-{target}.tar.zst"
        compress(tar, archive)
    line = f"{sha256_file(archive)}  {archive.name}\n"
    (out / f"ragon-desk-{target}.sha256").write_text(line, encoding="utf-8")
    if append_to is not None:
        existing = append_to.read_text(encoding="utf-8") if append_to.is_file() else ""
        kept = [x for x in existing.splitlines(True) if not x.rstrip().endswith(archive.name)]
        if kept and not kept[-1].endswith("\n"):
            kept[-1] += "\n"
        append_to.write_text("".join(kept) + line, encoding="utf-8")
    return archive


def main(argv: list[str] | None = None) -> int:
    """Parse the command line and build one target."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--target", required=True, choices=TARGETS)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--pins", type=Path, default=DESK_ENV / "pins")
    parser.add_argument("--offline-dir", type=Path, help="fixtures named by SHA-256; no network")
    parser.add_argument("--cc", default="x86_64-w64-mingw32-gcc", help="Windows tool compiler")
    parser.add_argument(
        "--append-to", type=Path, help="a ragon-<target>.sha256sums to add the line to"
    )
    parser.add_argument(
        "--gate-only", action="store_true", help="run the licence and pin gate and stop"
    )
    args = parser.parse_args(argv)
    try:
        wheels = check_gate(args.pins, args.target)
        if args.gate_only:
            sys.stdout.write(f"gate passed: {len(wheels)} wheels for {args.target}\n")
            return 0
        archive = build(args.target, args.out, args.pins, args.offline_dir, args.cc, args.append_to)
    except GateError as error:
        sys.stderr.write(f"desk bundle refused: {error}\n")
        return 1
    sys.stdout.write(f"{archive} {sha256_file(archive)}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
