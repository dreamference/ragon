"""`ragon-log` names every `windows-sys` feature it uses, so it compiles for Windows on its own (tracker #6668).

A build of more than one crate unifies features, which hides a missing one. So the crate is copied
out of the checkout and compiled alone, by the real cargo, for Windows. `cargo check` needs the
target's standard library and no linker, so a Linux or Mac host with that target runs this too.
"""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

CRATES = Path(__file__).resolve().parents[1] / "ragon-rs"
TARGET = "x86_64-pc-windows-msvc"


def _has_target() -> bool:
    if not shutil.which("cargo") or not shutil.which("rustc"):
        return False
    libdir = subprocess.run(
        ["rustc", "--print", "target-libdir", "--target", TARGET],
        capture_output=True,
        text=True,
    )
    return libdir.returncode == 0 and any(Path(libdir.stdout.strip()).glob("libstd-*.rlib"))


@pytest.mark.skipif(not _has_target(), reason=f"needs cargo and the {TARGET} standard library")
@pytest.mark.xfail(strict=True, reason="bug #6668: two windows-sys features are not named")
def test_the_log_crate_compiles_for_windows_on_its_own(tmp_path: Path) -> None:
    """The library alone first, then with its tests, as `cargo test -p ragon-log` builds it."""
    crate = tmp_path / "log"
    shutil.copytree(CRATES / "log", crate, ignore=shutil.ignore_patterns("target"))
    shutil.copytree(CRATES / "vectors", tmp_path / "vectors")  # the tests take these in by path
    env = dict(os.environ)
    env.setdefault("CARGO_TARGET_DIR", str(tmp_path / "target"))
    for what in (["--lib"], ["--all-targets"]):
        built = subprocess.run(
            ["cargo", "check", "--target", TARGET, *what],
            cwd=crate,
            env=env,
            capture_output=True,
            text=True,
            timeout=900,
        )
        assert built.returncode == 0, built.stderr[-4000:]
