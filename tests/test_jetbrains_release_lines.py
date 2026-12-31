"""The JetBrains core tests run on landings of a release line too, not on main alone (#1208)."""

from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github" / "workflows" / "jetbrains-core.yml"


def test_the_core_tests_run_on_a_push_to_a_release_line():
    workflow = yaml.safe_load(WORKFLOW.read_text())
    on = workflow.get("on", workflow.get(True))  # YAML 1.1 reads the key `on` as true
    assert {"main", "next/**"} <= set(on["push"]["branches"])
    assert "ide/jetbrains/**" in on["push"]["paths"]
    commands = [step.get("run", "") for step in workflow["jobs"]["core"]["steps"]]
    assert any(":core:test" in command for command in commands)
