#!/usr/bin/env python3
"""The Mac node's sidecar runtime: the directory mac_engine_tarball.py packs as sidecars/.

install.sh runs `sidecars/python/bin/python3 -I -m dreamference.chat.mac_sidecars install --bundle
sidecars`, so the bundle holds the pinned CPython for Apple silicon (the desk environment's pin) with
the hash-pinned wheels of scripts/mac_sidecars_lock.txt (speech, image search and SearXNG's own
requirements), the SearXNG package from a pinned source archive, and this checkout's `dreamference`
package. The tarball and install.sh refuse links, so every link in the runtime becomes a copy.

    mac_sidecars_bundle.py build --out sidecars-bundle

The pure parts (links to copies, the layout check) are tested on Linux in
tests/test_mac_sidecars_bundle.py; the network build runs on the Mac engine job.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path
from typing import Final

SCRIPTS: Final[Path] = Path(__file__).resolve().parent
REPO_ROOT: Final[Path] = SCRIPTS.parent
TARGET: Final[str] = "aarch64-apple-darwin"
LOCK: Final[Path] = SCRIPTS / "mac_sidecars_lock.txt"
CPYTHON_PIN: Final[Path] = REPO_ROOT / "ragon-rs" / "desk-env" / "pins" / "cpython.json"
SEARXNG_COMMIT: Final[str] = "d32e8c0b9d3457cb8fac222ab7696fe0dd1a7504"
SEARXNG_SHA256: Final[str] = "d5040481f9a86afb5e50f22d9c2c887677b3a124e50a35c7488d07abaa9975e7"
SEARXNG_URL: Final[str] = f"https://github.com/searxng/searxng/archive/{SEARXNG_COMMIT}.tar.gz"
PYTHON: Final[str] = "python/bin/python3"


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def fetch(url: str, sha256: str, dest: Path) -> Path:
    """Downloads url to dest and refuses it unless it hashes to sha256."""
    with urllib.request.urlopen(url, timeout=300) as response:  # noqa: S310 - pinned https URL
        dest.write_bytes(response.read())
    if sha256_file(dest) != sha256:
        raise SystemExit(f"{url} does not match its pinned SHA-256")
    return dest


def dereference_links(root: Path) -> int:
    """Replaces every symbolic link under root by a copy of what it points at (a link to a
    folder becomes a folder, a dangling link is removed); returns how many were replaced."""
    count = 0
    boundary = root.resolve()
    for _ in range(8):  # a copied folder can hold more links
        links = [p for p in root.rglob("*") if p.is_symlink()]
        if not links:
            return count
        for link in links:
            if not link.is_symlink():
                continue
            target = link.resolve()
            if not target.is_relative_to(boundary):
                raise SystemExit(f"{link}: the link leaves {root} ({target}); refusing to bundle it")
            link.unlink()
            count += 1
            if not target.exists():
                continue
            if target.is_dir():
                shutil.copytree(target, link, symlinks=True)
            else:
                shutil.copy2(target, link)
    raise SystemExit(f"{root}: links nest too deep to flatten")


def check_layout(out: Path) -> None:
    python = out / PYTHON
    if not python.is_file() or not python.stat().st_mode & 0o111:
        raise SystemExit(f"{python} is missing or not executable")
    if not any(out.glob("python/lib/python3.*/site-packages/searx/webapp.py")):
        raise SystemExit("SearXNG is not installed in the packed runtime")
    if not any(out.glob("python/lib/python3.*/site-packages/dreamference/chat/mac_sidecars.py")):
        raise SystemExit("the dreamference package is not in the packed runtime")
    if not any(out.glob("python/lib/python3.*/site-packages/cryptography/__init__.py")):
        raise SystemExit("cryptography is not installed in the packed runtime")
    links = [p.relative_to(out).as_posix() for p in out.rglob("*") if p.is_symlink()]
    if links:
        raise SystemExit(f"links left in the bundle: {links[:3]}")
    appledouble = [p.name for p in out.rglob("._*")]
    if appledouble:
        raise SystemExit(f"AppleDouble files in the bundle: {appledouble[:3]}")


def _site_packages(out: Path) -> Path:
    found = sorted((out / "python" / "lib").glob("python3.*/site-packages"))
    if not found:
        raise SystemExit("the CPython archive has no lib/python3.*/site-packages")
    return found[0]


def assemble(out: Path, cpython: Path, wheels: list[Path], searxng: Path, repo: Path) -> None:
    """Builds the bundle in out from a CPython archive, wheels, SearXNG's source archive and the
    repository's dreamference package."""
    if out.exists():
        shutil.rmtree(out)
    (out / "python").mkdir(parents=True)
    with tarfile.open(cpython) as tar:
        for member in tar:
            parts = Path(member.name).parts[1:]
            if not parts or ".." in parts or member.name.startswith("/"):
                continue
            member.name = "/".join(parts)
            tar.extract(member, out / "python", filter="tar")
    site = _site_packages(out)
    for wheel in wheels:
        with zipfile.ZipFile(wheel) as z:
            z.extractall(site)  # noqa: S202 - the wheel is pinned by hash
    with tarfile.open(searxng) as tar:
        prefix = tar.getnames()[0].split("/")[0]
        for member in tar:
            if member.name.startswith(f"{prefix}/searx/") and not member.issym():
                member.name = member.name[len(prefix) + 1 :]
                tar.extract(member, site, filter="data")
    shutil.copytree(
        repo / "dreamference", site / "dreamference", ignore=shutil.ignore_patterns("__pycache__")
    )
    dereference_links(out)
    check_layout(out)


def build(out: Path) -> None:
    pin = json.loads(CPYTHON_PIN.read_text(encoding="utf-8"))["archives"][TARGET]
    with tempfile.TemporaryDirectory(prefix="mac-sidecars-") as tmp:
        work = Path(tmp)
        cpython = fetch(pin["url"], pin["sha256"], work / "cpython.tar.gz")
        searxng = fetch(SEARXNG_URL, SEARXNG_SHA256, work / "searxng.tar.gz")
        wheels = work / "wheels"
        wheels.mkdir()
        subprocess.run(
            [sys.executable, "-m", "pip", "download", "--require-hashes", "--no-deps",
             "--only-binary=:all:", "--python-version", "3.12", "--implementation", "cp",
             "--abi", "cp312", "--platform", "macosx_11_0_arm64", "--platform", "macosx_14_0_arm64",
             "--platform", "macosx_10_13_universal2", "--platform", "macosx_10_9_universal2",
             "--platform", "any", "--dest", str(wheels), "--requirement", str(LOCK)],
            check=True,
        )  # fmt: skip
        assemble(out, cpython, sorted(wheels.glob("*.whl")), searxng, REPO_ROOT)
    print(f"sidecar runtime in {out}")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("build", help="fetch the pins and assemble the bundle").add_argument(
        "--out", type=Path, required=True
    )
    args = ap.parse_args(argv)
    build(args.out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
