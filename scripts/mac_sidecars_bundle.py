#!/usr/bin/env python3
"""Builds the Mac node's sidecar runtime, `sidecars-bundle/`, which mac_engine_tarball.py packs as sidecars/.

The bundle is what install.sh hands to `dreamference.chat.mac_sidecars install --bundle`:

    python/                  the pinned relocatable CPython (ragon-rs/desk-env/pins/cpython.json) with
                             the hash-pinned wheels and SearXNG's `searx` package (pinned source archive)
                             in its own site-packages; pip is removed
    python/lib/python3.X/site-packages/dreamference/   the modules the three daemons import (a bare
                             package: the sidecars never import the rest of the product)
    platform.json            the registry entry with the built-in memory caps

The three daemons run `python -I -m searx.webapp`, `-m dreamference.chat.siglip_onnx_server` and
`-m dreamference.chat.speech_native` from this one interpreter. Every download is checked against a
sha256 in the repository; a pin that is empty makes the build refuse. Run on a macOS arm64 runner:

    mac_sidecars_bundle.py --out sidecars-bundle
"""

import argparse
import ast
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from collections.abc import Callable
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CPYTHON_PINS = REPO / "ragon-rs" / "desk-env" / "pins" / "cpython.json"
PINS = REPO / "scripts" / "mac_sidecars" / "pins.json"
WHEELS = REPO / "scripts" / "mac_sidecars" / "requirements.txt"
TARGET = "aarch64-apple-darwin"
PYTHON_RELATIVE = "python/bin/python3"
ENTRY_MODULES = (
    "dreamference.chat.mac_sidecars",
    "dreamference.chat.siglip_onnx_server",
    "dreamference.chat.speech_native",
)
PACKAGE_NOTE = '"""The sidecar runtime\'s slice of the package."""\n'
EPOCH = "1700000000"

Fetch = Callable[[str, str, Path], None]
Run = Callable[[list[str], dict[str, str]], None]


def fail(message: str) -> "SystemExit":
    return SystemExit(f"mac_sidecars_bundle: {message}")


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def download(url: str, sha256: str, dest: Path) -> None:
    """Fetches an https URL to dest and refuses it unless it has the pinned sha256."""
    if not url.startswith("https://"):
        raise fail(f"not an https URL: {url}")
    if len(sha256) != 64:
        raise fail(f"no sha256 pin for {url}")
    with urllib.request.urlopen(url) as reply, dest.open("wb") as out:
        shutil.copyfileobj(reply, out)
    if sha256_of(dest) != sha256:
        dest.unlink()
        raise fail(f"{url} does not match its pinned sha256")


def run_command(command: list[str], env: dict[str, str]) -> None:
    try:
        subprocess.run(command, check=True, env=env)
    except subprocess.CalledProcessError as exc:
        raise fail(
            f"{Path(exc.cmd[0]).name} {' '.join(exc.cmd[1:4])} failed with status {exc.returncode}"
        ) from exc


def extract(archive: Path, into: Path) -> None:
    """Unpacks a tar.gz, refusing absolute, `..` and link-escaping members."""
    with tarfile.open(archive) as tar:
        for member in tar.getmembers():
            parts = Path(member.name).parts
            if member.name.startswith("/") or ".." in parts:
                raise fail(f"unsafe archive member {member.name}")
            if (member.issym() or member.islnk()) and (
                member.linkname.startswith("/") or ".." in Path(member.linkname).parts
            ):
                raise fail(f"unsafe archive link {member.name} -> {member.linkname}")
        tar.extractall(into, filter="tar")


def pinned(name: str, entry: object) -> tuple[str, str]:
    if not isinstance(entry, dict) or not entry.get("url") or not entry.get("sha256"):
        raise fail(f"the pin for {name} is empty: fill scripts/mac_sidecars/pins.json")
    return str(entry["url"]), str(entry["sha256"])


def module_file(repo: Path, module: str) -> Path | None:
    path = repo.joinpath(*module.split("."))
    if path.with_suffix(".py").is_file():
        return path.with_suffix(".py")
    return None


def imported_modules(source: str) -> set[str]:
    found: set[str] = set()
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
            if node.module.split(".")[0] != "dreamference":
                continue
            found.add(node.module)
            found.update(f"{node.module}.{alias.name}" for alias in node.names)
        elif isinstance(node, ast.Import):
            found.update(a.name for a in node.names if a.name.split(".")[0] == "dreamference")
    return found


def module_closure(repo: Path, roots: tuple[str, ...] = ENTRY_MODULES) -> list[Path]:
    """The repo-relative .py files the entry modules import, transitively (packages' __init__ excluded)."""
    todo, seen = list(roots), set()
    while todo:
        name = todo.pop()
        file = module_file(repo, name)
        if file is None or name in seen:
            continue
        seen.add(name)
        todo.extend(imported_modules(file.read_text(encoding="utf-8")))
    return sorted(module_file(repo, n).relative_to(repo) for n in seen)  # type: ignore[union-attr]


def install_searx(archive: Path, url: str, src: Path, site: Path) -> None:
    """Copies the `searx` package of the pinned source archive into site-packages.

    SearXNG's setup.py imports searx (and so its dependencies) at build time and the archive has no
    git history, so the package is copied and given the frozen version module searx/version.py
    looks for; `python -I -m searx.webapp` needs nothing else.
    """
    src.mkdir()
    extract(archive, src)
    roots = [d for d in src.iterdir() if (d / "searx" / "webapp.py").is_file()]
    if len(roots) != 1:
        raise fail("the SearXNG archive has no searx/webapp.py")
    shutil.copytree(roots[0] / "searx", site / "searx", symlinks=True)
    commit = Path(url.split("?")[0]).name.removesuffix(".tar.gz")
    frozen = f'VERSION_STRING = "0+{commit[:8]}"\nVERSION_TAG = "0+{commit[:8]}"\nDOCKER_TAG = "0-{commit[:8]}"\n'
    (site / "searx" / "version_frozen.py").write_text(
        frozen + 'GIT_URL = "https://github.com/searxng/searxng"\nGIT_BRANCH = "pinned"\n',
        encoding="utf-8",
    )


def materialize_links(root: Path) -> None:
    """Replaces every symlink with a copy of its target: the engine tarball packs no links.

    CPython's `python3 -> python3.12` and the like become regular files (the interpreter finds its
    library relative to its own directory, so a copy works); a link that leaves the tree is refused.
    """
    for link in sorted(p for p in root.rglob("*") if p.is_symlink()):
        target = link.resolve()
        if not target.is_relative_to(root.resolve()) or not target.exists():
            raise fail(f"{link.relative_to(root)} links outside the runtime or to nothing")
        link.unlink()
        if target.is_dir():
            shutil.copytree(target, link, symlinks=False)
        else:
            shutil.copy2(target, link)


def drop_bytecode(root: Path) -> None:
    """Removes compiled bytecode: it embeds the build path, so it would make the bundle differ per run."""
    for pycache in root.rglob("__pycache__"):
        shutil.rmtree(pycache)
    for pyc in root.rglob("*.pyc"):
        pyc.unlink()


def site_packages(out: Path) -> Path:
    found = sorted((out / "python" / "lib").glob("python3.*/site-packages"))
    if not found:
        raise fail("the packed runtime has no site-packages")
    return found[0]


def platform_json(repo: Path) -> str:
    """The registry entry with the built-in caps, read from mac_platform_caps (stdlib-only modules)."""
    code = (
        "import json, sys; sys.path.insert(0, sys.argv[1]);"
        "import importlib.util as u, types;"
        "pkg = types.ModuleType('dreamference'); pkg.__path__ = [sys.argv[1] + '/dreamference'];"
        "sys.modules['dreamference'] = pkg;"
        "chat = types.ModuleType('dreamference.chat'); chat.__path__ = [sys.argv[1] + '/dreamference/chat'];"
        "sys.modules['dreamference.chat'] = chat;"
        "from dreamference.chat.mac_platform_caps import DARWIN, DEFAULT_CAPS;"
        "print(json.dumps({'platform': DARWIN, 'sidecar_memory_bytes': DEFAULT_CAPS}, indent=2, sort_keys=True))"
    )
    done = subprocess.run(
        [sys.executable, "-I", "-B", "-c", code, str(repo)],
        check=True,
        capture_output=True,
        text=True,
    )
    return done.stdout


def check_bundle(out: Path) -> list[str]:
    """Checks the layout install.sh and mac_sidecars rely on; returns the members as tarball names."""
    python = out / PYTHON_RELATIVE
    if not python.is_file() or not os.access(python.resolve(), os.X_OK):
        raise fail(f"no executable {PYTHON_RELATIVE} in the bundle")
    if not python.resolve().is_relative_to(out.resolve()):
        raise fail("the packed interpreter resolves outside the bundle")
    site = site_packages(out)
    if not (site / "searx" / "webapp.py").is_file():
        raise fail("SearXNG is not installed in the packed runtime")
    for module in ENTRY_MODULES:
        if not (site / (module.replace(".", "/") + ".py")).is_file():
            raise fail(f"{module} is not in the packed runtime")
    entry = json.loads((out / "platform.json").read_text(encoding="utf-8"))
    if entry.get("platform") != "darwin" or not entry.get("sidecar_memory_bytes"):
        raise fail("platform.json is not the darwin registry entry")
    if any(p.is_symlink() for p in out.rglob("*")):
        raise fail("the bundle holds a link: the engine tarball packs none")
    if any(p.suffix == ".pyc" or p.name == "__pycache__" for p in out.rglob("*")):
        raise fail("the bundle holds bytecode, which embeds the build path")
    if list((out / "python").rglob("ensurepip")) or list(site.glob("pip")):
        raise fail("the build-time pip is still in the runtime")
    return sorted(
        f"sidecars/{p.relative_to(out).as_posix()}" for p in out.rglob("*") if not p.is_dir()
    )


def build(
    out: Path,
    repo: Path = REPO,
    fetch: Fetch = download,
    run: Run = run_command,
) -> list[str]:
    """Builds the bundle into `out` (which must not exist) and returns its member names."""
    if out.exists():
        raise fail(f"{out} exists: build into a fresh directory")
    cpython = json.loads((repo / "ragon-rs/desk-env/pins/cpython.json").read_text(encoding="utf-8"))
    pins = json.loads((repo / "scripts/mac_sidecars/pins.json").read_text(encoding="utf-8"))
    cp_url, cp_sha = pinned("cpython", cpython["archives"].get(TARGET))
    sx_url, sx_sha = pinned("searxng", pins.get("searxng"))
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent, prefix=".sidecars-build-") as scratch_name:
        scratch = Path(scratch_name)
        stage = scratch / "bundle"
        stage.mkdir()
        archive, searx = scratch / "cpython.tar.gz", scratch / "searxng.tar.gz"
        fetch(cp_url, cp_sha, archive)
        extract(archive, stage)
        materialize_links(stage)
        python = stage / PYTHON_RELATIVE
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(scratch),
            "SOURCE_DATE_EPOCH": EPOCH,
            "PIP_DISABLE_PIP_VERSION_CHECK": "1",
            "PIP_NO_COMPILE": "1",
        }
        pip = [str(python), "-I", "-m", "pip", "install", "--require-hashes", "--no-deps"]
        run(
            [
                *pip,
                "--only-binary=:all:",
                "-r",
                str(repo / "scripts/mac_sidecars/requirements.txt"),
            ],
            env,
        )
        fetch(sx_url, sx_sha, searx)
        run([str(python), "-I", "-m", "pip", "uninstall", "-y", "pip"], env)
        site = site_packages(stage)
        install_searx(searx, sx_url, scratch / "searxng-src", site)
        for ensurepip in (stage / "python").rglob("ensurepip"):
            shutil.rmtree(ensurepip)
        package = site / "dreamference"
        (package / "chat").mkdir(parents=True)
        (package / "__init__.py").write_text(PACKAGE_NOTE, encoding="utf-8")
        (package / "chat" / "__init__.py").write_text(PACKAGE_NOTE, encoding="utf-8")
        for relative in module_closure(repo):
            shutil.copy2(repo / relative, site / relative)
        (stage / "platform.json").write_text(platform_json(site), encoding="utf-8")
        drop_bytecode(stage)
        members = check_bundle(stage)
        stage.rename(out)
    return members


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, required=True, help="the new sidecars-bundle directory")
    args = parser.parse_args(argv)
    version = tuple(int(part) for part in (platform.mac_ver()[0] or "0").split(".")[:1])
    if sys.platform != "darwin" or platform.machine() != "arm64" or version < (14,):
        raise fail(
            "the pinned wheels are macOS 14+ arm64 builds: run this on a macOS 14+ arm64 runner"
        )
    members = build(args.out)
    sys.stdout.write(f"sidecars bundle: {len(members)} files in {args.out}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
