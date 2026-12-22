"""The stale-catalog release test (tracker #734) runs in the release build, and a skip there fails."""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Final

import yaml

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
E2E: Final[str] = "tests/test_stale_model_e2e.py"


def test_the_release_build_runs_the_stale_model_test_against_the_ragon_it_built() -> None:
    workflow = yaml.safe_load((ROOT / ".github/workflows/release-build.yml").read_text())
    lines = [
        line.strip()
        for job in workflow["jobs"].values()
        for step in job.get("steps", [])
        for line in step.get("run", "").splitlines()
        if E2E in line and not line.strip().startswith("#")
    ]
    assert lines == [
        f'RAGON_E2E_BIN="$bin/ragon" RAGON_RELEASE_GATE=1 python -m pytest {E2E} -q -rs'
    ]


def run_e2e_without_a_binary(gate: bool) -> subprocess.CompletedProcess[str]:
    env = {k: v for k, v in os.environ.items() if k not in ("RAGON_E2E_BIN", "RAGON_RELEASE_GATE")}
    if gate:
        env["RAGON_RELEASE_GATE"] = "1"
    return subprocess.run(
        [sys.executable, "-m", "pytest", E2E, "-q", "-rs", "-p", "no:cacheprovider", "-n", "0"],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )


def test_without_a_built_ragon_the_release_gate_fails_and_the_suite_skips() -> None:
    plain = run_e2e_without_a_binary(gate=False)
    assert plain.returncode == 0 and "1 skipped" in plain.stdout, plain.stdout
    gated = run_e2e_without_a_binary(gate=True)
    assert gated.returncode != 0 and "needs a built ragon" in gated.stdout, gated.stdout
