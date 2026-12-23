"""Runs one step of windows.yml's `desktop` job as it stands there, outside that job.

    python .github/scripts/windows_desktop_step.py "Installer" x64

windows-signing.yml uses it, so that the signing check runs the release's own commands and not a
copy of them. The step's `env` is set, except what comes from a secret: those names keep the value
the caller gave them, or none.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

WINDOWS_YML = Path(__file__).resolve().parents[1] / "workflows" / "windows.yml"


def desktop_step(name: str, arch: str) -> tuple[str, dict[str, str]]:
    """The script and the plain environment of the step, with the matrix's `arch` filled in."""
    steps = yaml.safe_load(WINDOWS_YML.read_text(encoding="utf-8"))["jobs"]["desktop"]["steps"]
    found = [step for step in steps if step.get("name") == name]
    if len(found) != 1 or found[0].get("shell") != "pwsh":
        raise SystemExit(f"windows.yml's desktop job has no single pwsh step named {name!r}")

    def filled(text: str) -> str:
        text = str(text).replace("${{ matrix.arch }}", arch)
        if "${{" in text:
            raise SystemExit(f"{name!r} uses an expression this script does not know: {text}")
        return text

    env = {
        key: filled(value)
        for key, value in found[0].get("env", {}).items()
        if "secrets." not in str(value)
    }
    return filled(found[0]["run"]), env


def main(name: str, arch: str) -> int:
    """Runs the step in pwsh and returns its exit code."""
    script, env = desktop_step(name, arch)
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder) / "step.ps1"
        # As the runner starts a pwsh step: the first error stops it, and the last native exit code counts.
        tail = "\nif (Test-Path -LiteralPath variable:\\LASTEXITCODE) { exit $LASTEXITCODE }\n"
        file.write_text("$ErrorActionPreference = 'stop'\n" + script + tail, encoding="utf-8")
        return subprocess.run(
            ["pwsh", "-NoProfile", "-File", str(file)], env={**os.environ, **env}, check=False
        ).returncode


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
