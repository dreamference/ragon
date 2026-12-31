"""The release build's crate tests get the launcher it built, and none may skip for it (tracker #4177)."""

import os
import subprocess
from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"
STEP = "Test every ragon-rs crate"


def _run_step(tmp_path: Path, built: bool) -> subprocess.CompletedProcess:
    """The step's own script, with `cargo` recording its environment instead of testing."""
    steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["ragon-crates"]["steps"]
    names = [step.get("name") for step in steps]
    assert names.index("Build ragon") < names.index(STEP)
    step = steps[names.index(STEP)]
    assert "if" not in step and "continue-on-error" not in step
    bin_dir, home = tmp_path / "bin", tmp_path / "home"
    (home / ".cargo/bin").mkdir(parents=True)
    (home / ".cache/dreamference/ragon-codex/src/codex-rs").mkdir(parents=True)
    bin_dir.mkdir()
    launcher = tmp_path / "ragon"
    if built:
        launcher.write_text("#!/bin/sh\n")
        launcher.chmod(0o755)
    stubs = {
        bin_dir / "sudo": "true",
        # What `CodexBrandedBuilder.executable_path()` prints.
        bin_dir / "python": f'echo "{launcher}"',
        home / ".cargo/bin/cargo": f'env >"{tmp_path}/cargo-env"',
    }
    for path, body in stubs.items():
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)
    step_env = {k: v for k, v in step.get("env", {}).items() if "${{" not in str(v)}
    return subprocess.run(
        ["bash", "-e", "-c", step["run"]],
        env={
            "PATH": f"{bin_dir}:{os.defpath}",
            "HOME": str(home),
            "GITHUB_WORKSPACE": str(tmp_path),
            **step_env,
        },
        capture_output=True,
        text=True,
        timeout=60,
    )


def test_the_crate_tests_get_the_built_launcher_and_must_use_it(tmp_path: Path) -> None:
    done = _run_step(tmp_path, built=True)
    assert done.returncode == 0, done.stderr
    env = dict(
        line.split("=", 1)
        for line in (tmp_path / "cargo-env").read_text().splitlines()
        if "=" in line
    )
    assert env.get("RAGON_BIN") == str(tmp_path / "ragon")
    assert env.get("RAGON_REQUIRE_BUILT") == "1"


def test_the_crate_tests_fail_without_a_built_launcher(tmp_path: Path) -> None:
    done = _run_step(tmp_path, built=False)
    assert done.returncode != 0
    assert not (tmp_path / "cargo-env").exists(), "the crate tests started without a launcher"
