"""The Linux release lane runs the code index tests with its indexers, or fails (tracker #4083)."""

from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"


def _steps() -> list[dict]:
    return yaml.safe_load(WORKFLOW.read_text())["jobs"]["ragon"]["steps"]


def test_the_indexers_are_installed_before_the_router_tests() -> None:
    names = [step.get("name") for step in _steps()]
    install = names.index("Install the code indexers and their sandbox")
    assert install < names.index("Test the code index router")
    step = _steps()[install]
    assert step["if"] == "${{ runner.os == 'Linux' }}"
    for needed in ("bubblewrap", "rust-analyzer", "gradle", "JAVA_HOME", "ragon-admin code setup"):
        assert needed in step["run"], needed


def test_a_missing_indexer_fails_the_router_tests_on_linux() -> None:
    step = next(s for s in _steps() if s.get("name") == "Test the code index router")
    run = step["run"]
    linux = run[run.index('if [ "$RUNNER_OS" = Linux ]') : run.index("\nfi")]
    assert "export RAGON_REQUIRE_INDEXERS=1" in linux
    assert "loginctl enable-linger" in linux
    assert "if" not in step and "continue-on-error" not in step
