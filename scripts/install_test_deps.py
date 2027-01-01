#!/usr/bin/env python3
"""Install test-box dependencies from pinned binaries."""

import argparse
import os
import platform
import re
import subprocess
import sys
from pathlib import Path

HASH = re.compile(r"[ \t]+--hash=sha256:[0-9a-fA-F]{64}(?=[ \t]|$)")
PIN = re.compile(
    r"[a-zA-Z0-9][a-zA-Z0-9._-]*(?:\[[a-zA-Z0-9._,-]+\])?"
    r"==[a-zA-Z0-9][a-zA-Z0-9.+!_-]*(?:[ \t]*;[^\r\n]+)?"
)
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
        if not hashes or not PIN.fullmatch(pin) or re.search(r"[ \t]--", pin):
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
        missing = PIP_MISSING.search(completed.stderr)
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
    try:
        args = parser.parse_args()
        if args.stamp is not None:
            args.stamp.unlink(missing_ok=True)
        if not install_python(args):
            return 1
        if args.stamp is not None:
            args.stamp.touch()
    except (OSError, ValueError) as error:
        sys.stderr.write(f"{error}\n")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
