"""The hosted Windows node proof (ragon-tracker#317): by hand, on throwaway runners, never green by a skip."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any

import yaml

ROOT = Path(__file__).resolve().parent.parent
FILE = ROOT / ".github" / "workflows" / "windows-node-proof.yml"
HARNESS = (ROOT / "tests" / "windows" / "node-proof.ps1").read_text(encoding="utf-8")


def workflow() -> dict[Any, Any]:
    data: dict[Any, Any] = yaml.safe_load(FILE.read_text(encoding="utf-8"))
    return data


def proof_step() -> str:
    steps = workflow()["jobs"]["proof"]["steps"]
    return str(next(s["run"] for s in steps if s.get("shell") == "powershell"))


def test_it_is_started_by_hand_only_and_reads_only() -> None:
    data = workflow()
    assert set(data[True]) == {"workflow_dispatch"}
    assert set(data["permissions"].values()) == {"read"}
    assert "secrets." not in FILE.read_text(encoding="utf-8")


def test_it_runs_only_on_githubs_own_runners() -> None:
    jobs = workflow()["jobs"]
    assert {name: job["runs-on"] for name, job in jobs.items()} == {
        "artifacts": "ubuntu-24.04",
        "proof": "windows-2025",
    }


def test_no_step_may_fail_quietly() -> None:
    text = FILE.read_text(encoding="utf-8")
    assert "continue-on-error" not in text
    assert text.count("if-no-files-found: error") == 2
    assert "the proof wrote no record" in proof_step()


def test_both_rollback_controls_run_and_must_be_caught() -> None:
    job = workflow()["jobs"]["proof"]
    controls = job["strategy"]["matrix"]["control"]
    declared = re.search(r"\[ValidateSet\(([^)]*)\)\]\[string\]\$Control", HARNESS)
    assert declared is not None
    assert (
        controls
        == re.findall(r'"([^"]+)"', declared.group(1))
        == ["none", "lose-data", "leave-node"]
    )
    step = proof_step()
    for expected in (
        "pre-existing file missing after failure: 'programdata/models/proof-model/weights.safetensors'",
        "inventory drift on 'service_present'",
    ):
        assert expected in step
    assert "models\\proof-model\\weights.safetensors" in HARNESS
    assert "$Code -eq 1 -and $Text.Contains($Caught)" in step


def test_a_build_from_a_fork_or_another_workflow_is_refused() -> None:
    steps = workflow()["jobs"]["artifacts"]["steps"]
    collect = next(s["run"] for s in steps if s.get("id") == "collect")
    assert ".head_repository.full_name == $repo" in collect
    assert ".github/workflows/release.yml" in collect and "pull_request" not in collect
    assert "ssh-keygen -Y verify" in collect


def test_a_hosted_record_is_graded_as_partial() -> None:
    assert "-Mode grade -AllowPartial" in proof_step()
    assert "a hosted record is a partial proof" in HARNESS


def test_a_build_the_installer_would_give_no_wsl_is_never_taken_silently() -> None:
    steps = workflow()["jobs"]["artifacts"]["steps"]
    collect = next(s["run"] for s in steps if s.get("id") == "collect")
    installer = (ROOT / "install.ps1").read_text(encoding="utf-8")
    assert '[version]"0.9.11"' in installer
    assert 'sort -V | head -1)" != 0.9.11' in collect
    assert "its installer has no WSL part" in collect and "built_as: $built_as" in collect


def test_a_live_step_that_hangs_ends_and_leaves_its_output() -> None:
    live = HARNESS[HARNESS.index('if ($Mode -in @("run", "hosted"))') :]
    assert "Invoke-ProofCommand" not in live
    assert "did not end within" in HARNESS
    # On a real machine no install or uninstall is ever stopped half-way: 0 means no limit.
    assert "$InstallMinutes = if ($Hosted) { 7 } else { 0 }" in live
    assert "$Minutes -eq 0 -or" in HARNESS
    changing = [
        line
        for line in live.splitlines()
        if "Invoke-LiveStep" in line and ("$InstallArgs" in line or '"-Uninstall"' in line)
    ]
    assert len(changing) == 4
    refused = [line for line in changing if not line.rstrip().endswith("$InstallMinutes")]
    assert len(refused) == 1 and '"install as the machine is"' in refused[0]  # hosted runs only
    steps = workflow()["jobs"]["proof"]["steps"]
    step = next(s for s in steps if "Install, record" in s.get("name", ""))
    assert step["timeout-minutes"] < workflow()["jobs"]["proof"]["timeout-minutes"]
    assert "Tee-Object -FilePath report\\verdict.txt" in step["run"]
