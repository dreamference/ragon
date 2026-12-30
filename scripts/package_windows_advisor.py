"""Build the native node's relocatable ragon-admin from the product wheel.

The runner can be Linux or Windows. Dependency wheels, the private interpreter
and the console launcher all target Windows x64; the installed node needs no pip.
"""

import configparser
import importlib.metadata
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path
from typing import Final

from installer.scripts import Script
from windows_sidecars import ROOT, fetch

PYTHON = {
    "name": "python.tar.gz",
    "url": "https://github.com/astral-sh/python-build-standalone/releases/download/20261026/"
    "cpython-3.12.16%2B20261026-x86_64-pc-windows-msvc-install_only_stripped.tar.gz",
    "sha256": "1f2ab53880fc67ea323398c6388e05af28addc99a8e389209f08a51fdff4b149",
    "bytes": 22014416,
}
REQUIREMENTS = ROOT / ".github/ci-requirements/windows-advisor.txt"
PIP = [sys.executable, "-m", "pip"]

# setuptools' script-generation stubs and Torch's protobuf compiler are build tools.
UNUSED_PROGRAMS: Final = (
    "setuptools/cli.exe",
    "setuptools/cli-32.exe",
    "setuptools/cli-64.exe",
    "setuptools/cli-arm64.exe",
    "setuptools/gui.exe",
    "setuptools/gui-32.exe",
    "setuptools/gui-64.exe",
    "setuptools/gui-arm64.exe",
    "torch/bin/protoc.exe",
)


def build(out: Path) -> None:
    """Assemble in a fresh directory, so an earlier build cannot supply a missing file."""
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as temp:
        work = Path(temp)
        fetch([PYTHON], work)
        with tarfile.open(work / PYTHON["name"]) as archive:
            archive.extractall(work, filter="data")
        runtime = out / "advisor-runtime"
        (work / "python").rename(runtime)
        packages = runtime / "Lib/site-packages"
        shutil.rmtree(packages)
        subprocess.run(
            [
                *PIP, "install", "--target", str(packages), "--platform", "win_amd64",
                "--implementation", "cp", "--python-version", "3.12", "--abi", "cp312",
                "--require-hashes", "--only-binary=:all:", "--no-deps", "--no-compile",
                "-r", str(REQUIREMENTS),
            ],
            check=True,
        )
        for name in UNUSED_PROGRAMS:
            try:
                (packages / name).unlink()
            except FileNotFoundError:
                raise SystemExit(f"Advisor dependency is missing expected unused program: {name}") from None
        subprocess.run([*PIP, "wheel", "--no-deps", "-w", str(work), str(ROOT)], check=True)
        (wheel,) = work.glob("dreamference-*.whl")
        with zipfile.ZipFile(wheel) as product:
            product.extractall(packages)
        # Read the same console entry point as a wheel install. The launcher resolves this
        # interpreter from its own path, including after update or rollback to another tree.
        (metadata,) = packages.glob("dreamference-*.dist-info/entry_points.txt")
        entries = configparser.ConfigParser()
        entries.read(metadata, encoding="utf-8")
        module, attr = entries["console_scripts"]["ragon-admin"].split(":")
        name, exe = Script("ragon-admin", module, attr, "console").generate(
            r"<launcher_dir>\advisor-runtime\python.exe", "win-amd64"
        )
        (out / name).write_bytes(exe)
        dist = importlib.metadata.distribution("installer")
        license_file = next(path for path in dist.files if path.parts[-2:] == ("licenses", "LICENSE"))
        shutil.copyfile(dist.locate_file(license_file), runtime / "console-launcher-LICENSE.txt")
        # An elevated command imports only from the installed node, even from a writable
        # working directory or a shell with PYTHONPATH set.
        (runtime / "python312._pth").write_text(
            ".\nLib\nDLLs\nLib/site-packages\n../ragon-admin.exe\n", encoding="ascii"
        )


if __name__ == "__main__":
    build(Path(sys.argv[1]).resolve())
