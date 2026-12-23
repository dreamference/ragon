"""Build the pinned native Matrix homeserver and stage its MinGW runtime for the sidecar archive.

Run on the build host with Rust's x86_64-pc-windows-gnu target, MinGW-w64 C/C++, CMake,
and target-aware libclang headers. The Windows node runs the resulting executable directly.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

REVISION = "7801b8ec6f7773d90b1bbfeeb352012d6e004e96"
TARGET = "x86_64-pc-windows-gnu"
RUNTIME_DLLS = ("libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll")


def build(source: Path, target_dir: Path, output: Path) -> None:
    """Stage a complete build in a new directory, leaving no partial bundle on failure."""
    source = source.resolve(strict=True)
    target_dir = target_dir.resolve()
    output = output.resolve()
    git = ["git", "-C", str(source)]
    revision = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
    if revision != REVISION or subprocess.check_output([*git, "status", "--porcelain"]):
        raise SystemExit(f"Use a clean tuwunel v1.9.3 checkout at {REVISION}")
    if output.exists():
        raise SystemExit("Use a new staging directory")

    compiler = (
        os.environ.get(f"CXX_{TARGET}")
        or os.environ.get(f"CXX_{TARGET.replace('-', '_')}")
        or "x86_64-w64-mingw32-g++"
    )
    dlls = []
    for name in RUNTIME_DLLS:
        result = subprocess.check_output([compiler, f"-print-file-name={name}"], text=True).strip()
        dll = Path(result)
        if not dll.is_absolute() or not dll.is_file():
            raise SystemExit(f"The target C++ compiler could not locate {name}")
        dlls.append(dll)

    subprocess.run(
        [
            "cargo",
            "build",
            "--release",
            "--locked",
            "-p",
            "tuwunel",
            "--target",
            TARGET,
            "--target-dir",
            str(target_dir),
            "--no-default-features",
            "--features",
            "direct_tls,element_hacks",
        ],
        cwd=source,
        env={**os.environ, f"CXX_{TARGET}": compiler},
        check=True,
    )
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        stage = Path(temp) / "bundle"
        stage.mkdir()
        for file in [target_dir / TARGET / "release" / "tuwunel.exe", *dlls]:
            shutil.copy2(file, stage / file.name)
        shutil.copy2(source / "LICENSE", stage / "LICENSE-tuwunel")
        stage.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="clean checkout of the pinned tuwunel tag")
    parser.add_argument("target_dir", type=Path, help="Cargo build cache")
    parser.add_argument("output", type=Path, help="new directory for the executable and DLLs")
    args = parser.parse_args()
    build(args.source, args.target_dir, args.output)
