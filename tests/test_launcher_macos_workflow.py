"""The launcher's macOS test row (.github/workflows/launcher-macos.yml): read, never run.

It must run the launcher's and the supervisor's tests in the Codex export, on GitHub's own runner
(a pull request never reaches a self-hosted one), and only when the repository variable asks.
"""

from __future__ import annotations

import sys
from pathlib import Path

import pytest
import yaml
from test_box_proofs import _nightly

ROOT = Path(__file__).resolve().parents[1]
FILE = ROOT / ".github" / "workflows" / "launcher-macos.yml"


def workflow() -> dict:
    data = yaml.safe_load(FILE.read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def test_it_runs_on_a_pull_request_that_touches_the_launcher_or_the_patches():
    triggers = workflow()[True]
    for event in ("pull_request", "push"):
        paths = triggers[event]["paths"]
        assert "ragon-rs/**" in paths
        assert "codex-patches/**" in paths
    assert "workflow_dispatch" in triggers


def test_it_uses_a_hosted_mac_runner_and_the_variable_gate():
    job = workflow()["jobs"]["launcher"]
    assert job["runs-on"] == "macos-15"
    assert "vars.LAUNCHER_MACOS_CI == 'true'" in job["if"]
    assert "self-hosted" not in FILE.read_text(encoding="utf-8").split("jobs:")[1]


def test_it_tests_the_launcher_and_the_supervisor_in_the_export_never_in_codex():
    steps = workflow()["jobs"]["launcher"]["steps"]
    export = next(s for s in steps if s.get("name") == "Export")["run"]
    assert "prepare_source" in export and "fetch_rusty_v8" in export
    assert "RAGON_EXPORT" in export
    run = next(s for s in steps if s.get("name") == "Launcher and supervisor tests")["run"]
    assert 'cd "$RAGON_EXPORT"' in run
    assert "cargo test --release -p ragon-launcher -p ragon-supervisor" in run
    assert "codex/" not in run


def test_the_time_limit_leaves_room_for_a_build_without_a_cache():
    """The build alone took 118 minutes on GitHub's Mac, so a limit of 120 cancelled the tests (#5089)."""
    assert workflow()["jobs"]["launcher"]["timeout-minutes"] >= 180


def test_the_workflow_has_read_only_permissions():
    assert workflow()["permissions"] == {"contents": "read"}


def test_the_accounts_service_of_the_live_pairing_test_finds_its_packages():
    builder = next(
        s for s in workflow()["jobs"]["launcher"]["steps"] if s.get("name") == "Builder"
    )["run"]
    for package in ("argon2-cffi", "cryptography"):
        assert f"'{package}>=" in builder, package


def test_windows_qa_and_the_nightly_mac_give_the_live_pairing_test_its_python():
    """The two other runs of ragon-rs/tests/pairing_live.rs: each installs and names its Python."""
    qa = yaml.safe_load((ROOT / ".github/workflows/windows-qa.yml").read_text(encoding="utf-8"))
    steps = qa["jobs"]["launcher-tests"]["steps"]
    names = [s.get("name") for s in steps]
    builder = steps[names.index("Install the builder")]["run"]
    assert "cryptography>=" not in builder
    assert "--require-hashes" in builder
    assert ".github/ci-requirements/launcher-tests.txt" in builder
    tests = names.index("Launcher tests and public page tests")
    assert names.index("Install the builder") < tests
    before_cargo, found, _ = steps[tests]["run"].partition("windows_qa_launcher.py")
    assert found
    assert "$env:RAGON_TEST_PYTHON = (Get-Command python).Source" in before_cargo
    assert "$env:RAGON_SOURCE_CHECKOUT = $env:GITHUB_WORKSPACE" in before_cargo
    script = (ROOT / "scripts/qa/mac_nightly_launcher.sh").read_text(encoding="utf-8")
    assert "-m pip" not in script


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize("uv_rc", ["0", "1"], ids=["installed", "the install failed"])
def test_the_nightly_mac_fills_its_venv_and_names_it_to_the_launcher_tests(tmp_path, uv_rc):
    done = _nightly(tmp_path, UV_RC=uv_rc)
    state, home = tmp_path / "state", tmp_path / "home"
    python = f"{state}/venv/bin/python"
    call = (home / "uv-calls").read_text().splitlines()[0]
    assert call.startswith(f"pip install --python {python} "), call
    for package in ("rich", "requests", "toml", "pyyaml", "argon2-cffi>=", "cryptography>="):
        assert package in call, package
    if uv_rc == "0":
        assert "status=pass" in done.stdout, done.stdout + done.stderr
        seen = (home / "cargo-env").read_text().splitlines()
        assert seen and set(seen) == {f"{python} {state}/clone"}
    else:
        assert "status=fail" in done.stdout, done.stdout + done.stderr
        assert "detail=the test Python failed" in done.stdout
        assert not (home / "cargo-env").exists()
