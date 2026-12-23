"""The launcher's macOS test row (.github/workflows/launcher-macos.yml): read, never run.

It must run the launcher's and the supervisor's tests in the Codex export, on GitHub's own runner
(a pull request never reaches a self-hosted one), and only when the repository variable asks.
"""

from __future__ import annotations

from pathlib import Path

import yaml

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


def test_the_workflow_has_read_only_permissions():
    assert workflow()["permissions"] == {"contents": "read"}


def test_the_accounts_service_of_the_live_pairing_test_finds_its_packages():
    builder = next(
        s for s in workflow()["jobs"]["launcher"]["steps"] if s.get("name") == "Builder"
    )["run"]
    for package in ("argon2-cffi", "cryptography"):
        assert f"'{package}>=" in builder, package
