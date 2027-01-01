#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,cargo,git
# Checks the Python phase of the worktree proof from an environment without tokenizers.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6984 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cat > "$fixture/test_worktree_proof.py" <<'PY'
import os
import subprocess
from pathlib import Path

import pytest


@pytest.mark.xfail(strict=True, reason="bug #6984: worktree proof must provision tokenizers")
def test_worktree_proof_provisions_its_tokenizer(tmp_path):
    source = Path(os.environ["RUN_REPO"])
    repo = tmp_path / "source"
    repo.mkdir()
    # Keep the real Python tests and run script. With no Codex pin in this
    # fixture the subsequent workspace export exits before any Rust build.
    for name in ("dreamference", "runs", "tests"):
        (repo / name).symlink_to(source / name, target_is_directory=True)
    env = dict(os.environ, RUN_REPO=str(repo), RUN_ISSUE="5404",
               RUN_EVIDENCE=str(tmp_path / "evidence"))
    env.pop("PYTEST_ADDOPTS", None)
    proof = subprocess.run(
        ["bash", repo / "runs/5404.sh"],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        check=False,
    )
    assert proof.returncode == 1, proof.stdout
    assert any(line.startswith("5 passed") for line in proof.stdout.splitlines()), proof.stdout
PY
run_pytest 1 "$fixture/test_worktree_proof.py"
finish_run
