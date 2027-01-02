#!/usr/bin/env python3
"""Install test-box dependencies from pinned binaries."""

import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

NPM_LOCK_VERSION = 3
NODE_MODULES = "node_modules"
HASH = re.compile(r"[ \t]+--hash=sha256:[0-9a-fA-F]{64}(?=[ \t]|$)")
PIN = re.compile(
    r"[a-zA-Z0-9][a-zA-Z0-9._-]*(?:\[[a-zA-Z0-9._,-]+\])?"
    r"==[a-zA-Z0-9][a-zA-Z0-9.+!_-]*(?:[ \t]*;[^\r\n]+)?"
)
PIP_COLOR = re.compile(r"\x1b\[[0-9;]*m")
PIP_MISSING = re.compile(
    r"^ERROR: No matching distribution found for ([a-zA-Z0-9._-]+)"
    r"(?:\[[a-zA-Z0-9._,-]+\])?==([a-zA-Z0-9.+!_-]+)(?:\s|$)",
    re.MULTILINE,
)


def target_platform() -> str:
    """Return the host label used in the test-kit and dependency specs."""
    system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    machine = platform.machine().lower()
    arch = {"aarch64": "arm64", "amd64": "x86_64"}.get(machine, machine)
    return f"{system}-{arch}"


def validate_lock(path: Path) -> None:
    """Admit only pinned and hashed registry requirements with optional PEP 508 markers."""
    # pip accepts file URLs, local paths and options in requirements files. Some of those
    # select an sdist even when the caller supplied --only-binary.
    contents = path.read_text(encoding="utf-8").replace("\\\n", "")
    for lineno, line in enumerate(contents.splitlines(), start=1):
        requirement = re.split(r"^#|[ \t]+#", line.strip(), maxsplit=1)[0].rstrip()
        if not requirement:
            continue
        pin, hashes = HASH.subn("", requirement)
        if not hashes or not PIN.fullmatch(pin) or re.search(r"[ \t]--|\$\{", pin):
            raise ValueError(f"{path}:{lineno}: expected a hashed name==version requirement")


def run_pip(arguments: list[str], *, locked: bool = False) -> bool:
    """Run pip without local pip options or environment overrides."""
    env = {**os.environ, "PIP_CONFIG_FILE": os.devnull}
    cmd = [
        sys.executable,
        "-m",
        "pip",
        "--isolated",
        "--disable-pip-version-check",
        "--no-input",
        "install",
        *arguments,
    ]
    completed = subprocess.run(cmd, env=env, capture_output=True, text=True, errors="replace")
    sys.stdout.write(completed.stdout)
    sys.stderr.write(completed.stderr)
    if locked and completed.returncode:
        missing = PIP_MISSING.search(PIP_COLOR.sub("", completed.stderr))
        if missing:
            name, version = missing.groups()
            sys.stderr.write(
                f"❌ Source compilation refused on test box (P7): pypi package "
                f"'{name}@{version}' has no prebuilt binary for '{target_platform()}'.\n"
            )
    return completed.returncode == 0


def install_python(args: argparse.Namespace) -> bool:
    """Install bootstrap then locked dependencies, then the trusted local editable project."""
    locks = [*args.lock]
    if args.bootstrap is not None:
        locks.insert(0, args.bootstrap)
    for lock in locks:
        validate_lock(lock)
    flags = ["--only-binary=:all:", "--require-hashes", "--no-deps", "--force-reinstall"]
    if args.wheelhouse is not None:
        flags.extend(("--no-index", "--find-links", str(args.wheelhouse.resolve())))
    for lock in locks:
        if not run_pip([*flags, "-r", str(lock.resolve())], locked=True):
            return False
    if args.editable is not None:
        return run_pip(["--no-build-isolation", "--no-deps", "-e", str(args.editable.resolve())])
    return True


def npm_entry(node: Path) -> Path:
    """Find the npm implementation paired with the requested Node executable."""
    cli = node.parent / "node_modules" / "npm" / "bin" / "npm-cli.js"
    if cli.is_file():
        return cli
    return (node.parent / "npm").resolve()


def validate_npm_lock(project: Path) -> None:
    """Refuse unlocked installs and git sources that can run npm's prepare flow."""
    lock = json.loads((project / "package-lock.json").read_text(encoding="utf-8"))
    packages = lock.get("packages")
    if lock.get("lockfileVersion") != NPM_LOCK_VERSION or not isinstance(packages, dict):
        raise ValueError("A version 3 npm package lock is required")
    for location, entry in packages.items():
        if not (project / location).resolve().is_relative_to(project):
            raise ValueError(f"npm lock package is outside the project: {location}")
        source = entry.get("resolved", "")
        if entry.get("link"):
            if not source or not (project / source).resolve().is_relative_to(project):
                raise ValueError(f"npm link is outside the project: {location}")
            continue
        if NODE_MODULES not in Path(location).parts:
            continue
        if not source.startswith(("https://", "file:")) or not entry.get("integrity"):
            raise ValueError(f"npm lock package must name a hashed tarball: {location}")
        if source.startswith("file:"):
            local = (project / source.removeprefix("file:")).resolve()
            if not local.is_relative_to(project) or not local.name.endswith((".tgz", ".tar.gz")):
                raise ValueError(f"npm lock package must name an in-project tarball: {location}")


def install_npm(args: argparse.Namespace) -> bool:
    """Install without lifecycle scripts and verify the host's required native addons."""
    executable = shutil.which(args.node)
    if executable is None:
        raise ValueError("The pinned Node interpreter is not available")
    node = Path(executable).resolve()
    project = args.project.resolve()
    validate_npm_lock(project)
    env = {
        key: value for key, value in os.environ.items() if key not in {"NODE_OPTIONS", "NODE_PATH"}
    }
    env["PATH"] = str(node.parent) + os.pathsep + env.get("PATH", "")
    version = subprocess.check_output([node, "--version"], env=env, text=True, timeout=10).strip()
    if version.removeprefix("v") != args.node_version.removeprefix("v"):
        raise ValueError(f"Expected pinned Node {args.node_version}, found {version}")
    npm_args = ["ci", "--ignore-scripts", "--no-audit", "--no-fund"]
    if args.offline:
        npm_args.append("--offline")
    npm = subprocess.run([node, npm_entry(node), *npm_args], cwd=project, env=env)
    if npm.returncode:
        return False
    verifier = Path(__file__).with_name("verify_test_native_addons.cjs")
    result = subprocess.run(
        [node, verifier, "verify", project, target_platform()], cwd=project, env=env
    )
    return result.returncode == 0


def main() -> int:
    """Parse the install request and record completion only after a successful install."""
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="ecosystem", required=True)
    python = subparsers.add_parser("python", help="install hashed wheels with this interpreter")
    python.add_argument("--lock", type=Path, action="append", required=True)
    python.add_argument("--bootstrap", type=Path)
    python.add_argument("--wheelhouse", type=Path)
    python.add_argument("--editable", type=Path, help="trusted first-party pure-Python checkout")
    python.add_argument("--stamp", type=Path)
    python.set_defaults(install=install_python)
    npm = subparsers.add_parser("npm", help="install npm tarballs and verify native prebuilds")
    npm.add_argument("--project", type=Path, default=Path.cwd())
    npm.add_argument("--node", default="node")
    npm.add_argument(
        "--node-version", required=True, help="exact Node version pinned for the install"
    )
    npm.add_argument("--offline", action="store_true")
    npm.add_argument("--stamp", type=Path)
    npm.set_defaults(install=install_npm)
    args = parser.parse_args()
    try:
        if args.stamp is not None:
            args.stamp.unlink(missing_ok=True)
        if not args.install(args):
            return 1
        if args.stamp is not None:
            args.stamp.touch()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.stderr.write(f"{error}\n")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
