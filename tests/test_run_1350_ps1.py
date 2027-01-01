"""The compiler that runs/1350.ps1 gives the build inside its service test (tracker #6941).

The script starts that test outside cargo, and the test then builds the runner with cargo. A crate
may carry its own rust-toolchain.toml (thiserror asks for rust-src), so with no toolchain named
rustup changes the installed compiler in the middle of that build. The script's own function runs
here under a real PowerShell; cargo, rustup and the built test are small stand-ins.
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

RUNS = Path(__file__).resolve().parent.parent / "runs"
PWSH = os.environ.get("RAGON_TEST_PWSH") or shutil.which("pwsh")
ACTIVE = "stable-x86_64-pc-windows-msvc"

pytestmark = [
    pytest.mark.skipif(sys.platform == "win32", reason="the stand-in programs are shell scripts"),
    pytest.mark.skipif(
        not PWSH and not os.environ.get("RAGON_REQUIRE_PWSH"),
        reason="pwsh is not installed (CI sets RAGON_REQUIRE_PWSH=1)",
    ),
]

# Loads the functions of both scripts, without the run itself, and calls the service proof.
CALL = """
. (Join-Path $env:T_RUNS 'common.ps1')
$tree = [Management.Automation.Language.Parser]::ParseFile((Join-Path $env:T_RUNS '1350.ps1'), [ref]$null, [ref]$null)
$tree.FindAll({ $args[0] -is [Management.Automation.Language.FunctionDefinitionAst] }, $false) |
    ForEach-Object { . ([scriptblock]::Create($_.Extent.Text)) }
function Get-CimInstance { }  # Windows only; no service is left to remove.
$evidence = $fixture = $env:T_OUT
Invoke-SchedulerServiceProof @('test', '--test', 'scheduler')
"""


def _program(path: Path, body: str) -> None:
    path.write_text("#!/bin/sh\n" + body, encoding="utf-8")
    path.chmod(0o755)


def _toolchain_of_the_service_test(tmp_path: Path, rustup: bool = True, **env: str) -> str:
    """Runs the service proof and returns the RUSTUP_TOOLCHAIN that its test program was given."""
    assert PWSH, "RAGON_REQUIRE_PWSH is set but pwsh is not on PATH"
    programs, out = tmp_path / "bin", tmp_path / "out"
    programs.mkdir()
    out.mkdir()
    built = tmp_path / "scheduler-test"
    _program(
        built,
        f'printf %s "${{RUSTUP_TOOLCHAIN-}}" > "{out}/toolchain"\n'
        'echo "test $1 ... ok"\n'
        'echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out"\n',
    )
    _program(
        programs / "cargo.exe",
        f'printf %s "${{RUSTUP_TOOLCHAIN-}}" > "{out}/cargo-toolchain"\n'
        'echo \'{"reason":"compiler-artifact","target":{"name":"scheduler"},'
        f'"profile":{{"test":true}},"executable":"{built}"}}\'\n',
    )
    if rustup:
        _program(
            programs / "rustup.exe",
            f'[ "$*" = "show active-toolchain" ] && echo "{ACTIVE} (default)"\n',
        )
    clean = {k: v for k, v in os.environ.items() if k != "RUSTUP_TOOLCHAIN"}
    path = f"{programs}{os.pathsep}{os.environ['PATH']}"
    done = subprocess.run(
        [PWSH, "-NoProfile", "-NonInteractive", "-Command", CALL],
        cwd=tmp_path,
        env={**clean, "PATH": path, "T_RUNS": str(RUNS), "T_OUT": str(out), **env},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    nested = (out / "toolchain").read_text(encoding="utf-8")
    initial = (out / "cargo-toolchain").read_text(encoding="utf-8")
    assert initial == nested
    return nested


def test_the_nested_build_is_given_the_active_toolchain(tmp_path):
    assert _toolchain_of_the_service_test(tmp_path) == ACTIVE


def test_a_toolchain_that_the_caller_names_is_kept(tmp_path):
    assert _toolchain_of_the_service_test(tmp_path, RUSTUP_TOOLCHAIN="1.95.0") == "1.95.0"


def test_a_machine_without_rustup_still_runs_the_service_test(tmp_path):
    assert _toolchain_of_the_service_test(tmp_path, rustup=False) == ""
