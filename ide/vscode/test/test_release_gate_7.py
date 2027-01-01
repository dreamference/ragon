"""Exercise the documented Gate 7 IDE command in a disposable source copy."""

import os
from pathlib import Path
import subprocess

import pytest


class MissingPanelTools(AssertionError):
    """Packaging stopped at its desktop panel prerequisite."""


@pytest.mark.xfail(strict=True, raises=MissingPanelTools, reason="bug #4704: Gate 7 omits the panel tools")
def test_documented_ide_gate_packages_the_panel() -> None:
    root = Path(os.environ["RAGON_GATE_7_SOURCE"])
    guide = (root / "docs/dev/release-gate-7.md").read_text(encoding="utf-8")
    (command,) = (
        line for line in guide.splitlines()
        if line.startswith("(") and "cd ide/vscode && npm ci && npm run package" in line
    )
    result = subprocess.run(
        ["bash", "-ec", command], cwd=root, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, text=True, timeout=600, check=False,
    )
    print(result.stdout)
    if result.returncode and "the panel's build tools are not installed" in result.stdout:
        raise MissingPanelTools(result.stdout)
    assert result.returncode == 0
    assert len(list((root / "ide/vscode").glob("ragon-vscode-*.vsix"))) == 1
