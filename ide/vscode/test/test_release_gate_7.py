"""Exercise the documented Gate 7 IDE command in a disposable source copy."""

import os
from pathlib import Path
import subprocess

import pytest


def test_documented_ide_gate_packages_the_panel() -> None:
    source = os.environ.get("RAGON_GATE_7_SOURCE")
    if not source:
        pytest.skip("run via runs/4704.sh to use a disposable source copy")
    root = Path(source)
    guide = (root / "docs/dev/release-gate-7.md").read_text(encoding="utf-8")
    (command,) = (
        line
        for line in guide.splitlines()
        if line.startswith("(")
        and "cd ide/vscode && npm ci --ignore-scripts && npm run package" in line
    )
    result = subprocess.run(
        ["bash", "-ec", command],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=600,
        check=False,
    )
    print(result.stdout)
    assert result.returncode == 0
    assert len(list((root / "ide/vscode").glob("ragon-vscode-*.vsix"))) == 1
