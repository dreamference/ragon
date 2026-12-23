"""The Windows signing check runs the release's own steps, with no secret and nowhere but on a clean runner."""

import importlib.util
import os
import stat
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "windows-signing.yml"
SCRIPT = ROOT / ".github" / "scripts" / "windows_desktop_step.py"
STEPS = ("Sign and verify packaged desktop programs", "Installer")


@pytest.fixture(scope="module")
def helper():
    spec = importlib.util.spec_from_file_location("windows_desktop_step", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize("name", STEPS)
def test_the_check_takes_the_releases_step_with_the_arch_filled_in_and_no_secret(helper, name):
    script, env = helper.desktop_step(name, "x64")
    assert "release/sign-windows.ps1" in script and "x64" in script and "${{" not in script
    assert env == {"WINDOWS_SIGNING_TIMESTAMP_URL": "http://timestamp.digicert.com"}
    assert f"'{name}'" in WORKFLOW.read_text(encoding="utf-8")


def test_a_renamed_step_or_an_unknown_expression_stops_the_check(helper, tmp_path, monkeypatch):
    with pytest.raises(SystemExit, match="no single pwsh step"):
        helper.desktop_step("Installer of old", "x64")
    changed = tmp_path / "windows.yml"
    changed.write_text(helper.WINDOWS_YML.read_text(encoding="utf-8").replace(
        '"/DARCH=${{ matrix.arch }}"', '"/DARCH=${{ matrix.target }}"'), encoding="utf-8")  # fmt: skip
    monkeypatch.setattr(helper, "WINDOWS_YML", changed)
    with pytest.raises(SystemExit, match="does not know"):
        helper.desktop_step("Installer", "x64")


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in pwsh is a shell script")
def test_the_steps_exit_code_and_the_callers_certificate_get_through(tmp_path):
    pwsh = tmp_path / "pwsh"
    pwsh.write_text(
        '#!/bin/sh\necho "$WINDOWS_SIGNING_PFX $WINDOWS_SIGNING_TIMESTAMP_URL"\ncat "$3"\nexit 7\n'
    )
    pwsh.chmod(pwsh.stat().st_mode | stat.S_IXUSR)
    env = {
        **os.environ,
        "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
        "WINDOWS_SIGNING_PFX": "given",
    }
    result = subprocess.run(
        [sys.executable, str(SCRIPT), "Installer", "x64"], env=env, capture_output=True, text=True
    )
    assert result.returncode == 7, result.stderr
    assert (
        "given http://timestamp.digicert.com" in result.stdout and "uninstfinalize" in result.stdout
    )


def test_the_check_has_no_secret_and_trusts_its_certificate_on_a_throw_away_runner_only():
    data = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    assert "secrets." not in WORKFLOW.read_text(encoding="utf-8")
    assert data["permissions"] == {"contents": "read"}
    assert [job["runs-on"] for job in data["jobs"].values()] == ["windows-latest"]
    assert "release/sign-windows.ps1" in data[True]["push"]["paths"]
