"""Check the launcher's hosted and nightly macOS test paths.

It must run the launcher's and the supervisor's tests in the Codex export, on GitHub's own runner
(a pull request never reaches a self-hosted one), and only when the repository variable asks.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

import pytest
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


@pytest.mark.skipif(sys.platform == "win32", reason="the macOS nightly script uses POSIX bash")
def test_nightly_provisions_the_live_accounts_fixture(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Run the nightly build step with stand-ins for Git, uv, the export and Cargo."""
    state = tmp_path / "nightly state"
    (state / "clone" / ".git").mkdir(parents=True)
    export = state / "export"
    export.mkdir()
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    python = state / "venv" / "bin" / "python"
    python.parent.mkdir(parents=True)

    stubs = {
        bin_dir / "git": 'if [[ "$*" == *" rev-parse "* ]]; then echo 12345678; fi\n',
        bin_dir / "uv": """
[[ "$*" == "pip install --python $MAC_NIGHTLY_DIR/venv/bin/python argon2-cffi cryptography" ]] || exit 2
touch "$MAC_NIGHTLY_DIR/dependencies-ready"
""",
        # Like a uv venv: no pip module, so anything but the export fails.
        python: """
if [[ "$1" == "-" ]]; then
    printf 'export RAGON_EXPORT=%q\\n' "$MAC_NIGHTLY_DIR/export" > "$2"
else
    exit 2
fi
""",
        bin_dir / "cargo": """
set -eu
[[ "$PWD" == "$MAC_NIGHTLY_DIR/export" ]]
[[ "${RAGON_TEST_PYTHONPATH:-}" == "$MAC_NIGHTLY_DIR/clone" ]]
[[ "${RAGON_TEST_PYTHON:-}" == "$MAC_NIGHTLY_DIR/venv/bin/python" ]]
[[ "${RAGON_SOURCE_CHECKOUT:-}" == "$MAC_NIGHTLY_DIR/clone" ]]
[[ -f "$MAC_NIGHTLY_DIR/dependencies-ready" ]]
echo "fixture ready"
""",
    }
    for path, body in stubs.items():
        path.write_text("#!/bin/bash\n" + body)
        path.chmod(0o755)
    monkeypatch.setenv("PATH", str(bin_dir) + os.pathsep + os.environ["PATH"])
    monkeypatch.setenv("MAC_NIGHTLY_DIR", str(state))
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.delenv("RAGON_TEST_PYTHON", raising=False)
    monkeypatch.delenv("RAGON_TEST_PYTHONPATH", raising=False)
    monkeypatch.delenv("RAGON_SOURCE_CHECKOUT", raising=False)
    script = ROOT / "scripts" / "qa" / "mac_nightly_launcher.sh"
    subprocess.run(["bash", str(script), "--inner"], check=True, timeout=10)

    (log,) = (state / "logs").glob("run-*.log")
    output = log.read_text()
    assert "fixture ready\nINNER-RC=0\n" in output, output
