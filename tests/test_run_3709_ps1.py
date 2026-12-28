"""What runs/3709.ps1 settles before it starts anything (tracker #3709).

The script itself runs here, under a real PowerShell, with a small stand-in for the packed kit. It
refuses a machine that is no elevated Windows only after it has settled which kit it has, whose build
that is and which part of the run this is. So the refusal tells how far it came: `GUEST` means that
nothing before it was wrong. What comes after it is for a real Windows alone.
"""

import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "runs/3709.ps1"
PWSH = os.environ.get("RAGON_TEST_PWSH") or shutil.which("pwsh")
HEAD = "a" * 40
OTHER = "b" * 40
GUEST = "An elevated disposable Windows guest is required."
RECEIPT = "phase1-3709.txt"

pytestmark = [
    pytest.mark.skipif(
        sys.platform == "win32", reason="an elevated Windows would go on to the kit"
    ),
    pytest.mark.skipif(
        not PWSH and not os.environ.get("RAGON_REQUIRE_PWSH"),
        reason="pwsh is not installed (CI sets RAGON_REQUIRE_PWSH=1)",
    ),
]


def _pwsh(*args: str, cwd: Path, **env: str) -> subprocess.CompletedProcess[str]:
    assert PWSH, "RAGON_REQUIRE_PWSH is set but pwsh is not on PATH"
    ours = ("RUN_", "ROW_", "RAGON_NATIVE_")
    clean = {k: v for k, v in os.environ.items() if not k.startswith(ours)}
    return subprocess.run(
        [PWSH, "-NoProfile", "-NonInteractive", *args],
        cwd=cwd,
        env={**clean, **env},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )


def _pack(kit: Path, commit: str) -> Path:
    """A folder as the kit's packer leaves it: the candidate's stamp, the programs and their sums."""
    files = {
        "slot3709.ps1": "Set-Content (Join-Path $PSScriptRoot 'started') yes\n",
        "judge.ps1": "",
        "drills/base/COMMIT": "c" * 40 + "\n",
        "drills/cand/COMMIT": commit + "\n",
        "drills/cand/folder_drills.exe": "program of " + commit,
    }
    sums = ""
    for name, text in files.items():
        file = kit / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")
        sums += f"{hashlib.sha256(text.encode()).hexdigest()}  {name}\n"
    (kit / "SUMS").write_text(sums, encoding="utf-8")
    return kit


def _row(tmp_path: Path, commit: str = HEAD, expected: str | None = HEAD) -> Path:
    """The folder that the unattended runner makes: the script as row.ps1, what it was given beside it."""
    row = tmp_path / "win-vm-row"
    (row / "out").mkdir(parents=True)
    shutil.copy(SCRIPT, row / "row.ps1")
    _pack(row / "qualification", commit)
    if expected:
        told = json.dumps({"issue": "3709", "head": expected})
        (row / "issue.json").write_text(told, encoding="utf-8")
    return row


def _start_row(row: Path, phase: int) -> subprocess.CompletedProcess[str]:
    return _pwsh("-File", "row.ps1", cwd=row, ROW_PHASE=str(phase), ROW_OUT=str(row / "out"))


def _start_kit(
    tmp_path: Path, kit: Path, phase: int, **env: str
) -> subprocess.CompletedProcess[str]:
    """The other way in: the kit named, and the head in the environment."""
    out = tmp_path / "out"
    out.mkdir(exist_ok=True)
    env = {"RAGON_NATIVE_ARCHIVE_HEAD": HEAD, "ROW_PHASE": str(phase), "ROW_OUT": str(out), **env}
    script = tmp_path / "repo/runs/3709.ps1"
    script.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(SCRIPT, script)
    return _pwsh("-File", str(script), "-Kit", str(kit), cwd=tmp_path, **env)


def _receipt(kit: Path, head: str) -> str:
    """The receipt as the script's own function words it for this kit."""
    code = (
        "$tree = [Management.Automation.Language.Parser]::ParseFile($env:T_SCRIPT, [ref]$null, [ref]$null); "
        "$tree.FindAll({ $args[0] -is [Management.Automation.Language.FunctionDefinitionAst] }, $false) | "
        "ForEach-Object { . ([scriptblock]::Create($_.Extent.Text)) }; "
        "[Console]::Out.Write((Get-PhaseReceipt $env:T_KIT $env:T_HEAD))"
    )
    done = _pwsh("-Command", code, cwd=kit, T_SCRIPT=str(SCRIPT), T_KIT=str(kit), T_HEAD=head)
    assert done.returncode == 0 and done.stdout, done.stderr
    return done.stdout


def _failed(done: subprocess.CompletedProcess[str], head: str = HEAD) -> str:
    """Every run here ends in FAIL, with the receipt line last. Returns why."""
    last = done.stdout.strip().splitlines()[-1]
    assert last == (
        f"RUN-RESULT issue=3709 result=FAIL platform=windows head={head} needs=clean-install"
    ), done.stderr
    assert done.returncode == 1
    return done.stderr.strip()


def test_the_unattended_row_finds_the_kit_beside_it(tmp_path):
    assert _failed(_start_row(_row(tmp_path), 1)) == GUEST


@pytest.mark.parametrize("inside", ["", "qualification"])
def test_the_issue_runner_names_the_kit_and_the_head(tmp_path, inside):
    script = tmp_path / "repo/runs/3709.ps1"
    script.parent.mkdir(parents=True)
    shutil.copy(SCRIPT, script)
    _pack(tmp_path / "kit" / inside, HEAD)
    for name in ("empty", "out"):
        (tmp_path / name).mkdir()
    env = {"RUN_HEAD": HEAD, "RUN_KIT": str(tmp_path / "kit"), "ROW_OUT": str(tmp_path / "out")}
    done = _pwsh("-File", str(script), cwd=tmp_path / "empty", ROW_PHASE="1", **env)
    assert _failed(done) == GUEST


def test_a_kit_does_not_vouch_for_itself(tmp_path):
    why = _failed(_start_row(_row(tmp_path, expected=None), 1), head="unknown")
    assert "No expected head" in why


@pytest.mark.parametrize("phase", [1, 2])
def test_the_unattended_row_refuses_a_stale_kit(tmp_path, phase):
    row = _row(tmp_path, commit=OTHER)
    why = _failed(_start_row(row, phase))
    assert f"The kit is of {OTHER}, not of {HEAD}" in why
    assert not (row / "qualification/started").exists()


def test_a_named_stale_kit_is_refused(tmp_path):
    why = _failed(_start_kit(tmp_path, _pack(tmp_path / "kit", OTHER), 1))
    assert f"The kit is of {OTHER}, not of {HEAD}" in why


def test_heads_that_disagree_are_refused(tmp_path):
    why = _failed(_start_kit(tmp_path, _pack(tmp_path / "kit", HEAD), 1, RUN_HEAD=OTHER), "unknown")
    assert "do not agree" in why


@pytest.mark.parametrize("name", ["drills/cand/folder_drills.exe", "drills/cand/COMMIT"])
def test_a_kit_that_was_changed_after_packing_is_refused(tmp_path, name):
    kit = _pack(tmp_path / "kit", OTHER if name.endswith("COMMIT") else HEAD)
    (kit / name).write_text(HEAD, encoding="utf-8")
    why = _failed(_start_kit(tmp_path, kit, 1))
    assert f"{name} is not the file that was packed" in why


def test_the_second_part_of_the_unattended_row_needs_the_first(tmp_path):
    assert "Phase 1 of this kit and head has not passed" in _failed(_start_row(_row(tmp_path), 2))


def test_the_second_part_with_a_named_kit_needs_the_first(tmp_path):
    kit = _pack(tmp_path / "kit", HEAD)
    assert "Phase 1 of this kit and head has not passed" in _failed(_start_kit(tmp_path, kit, 2))


def test_the_second_part_goes_on_after_the_first(tmp_path):
    row = _row(tmp_path)
    receipt = _receipt(row / "qualification", HEAD)
    (row / "out" / RECEIPT).write_text(receipt, encoding="utf-8")
    assert _failed(_start_row(row, 2)) == GUEST


@pytest.mark.parametrize("other", ["head", "kit", "list"])
def test_the_receipt_of_another_first_part_does_not_count(tmp_path, other):
    row = _row(tmp_path)
    kit = row / "qualification"
    if other == "list":  # what the first part left for after the restart, gone since
        (kit / "after-restart.txt").write_text("a record\n", encoding="utf-8")
    receipt = _receipt(kit, OTHER if other == "head" else HEAD)
    (row / "out" / RECEIPT).write_text(receipt, encoding="utf-8")
    if other == "list":
        (kit / "after-restart.txt").unlink()
    if other == "kit":  # the same commit, packed again
        text = "another build"
        (kit / "drills/cand/folder_drills.exe").write_text(text, encoding="utf-8")
        sums = (kit / "SUMS").read_text(encoding="utf-8").splitlines()[:-1]
        sums.append(f"{hashlib.sha256(text.encode()).hexdigest()}  drills/cand/folder_drills.exe")
        (kit / "SUMS").write_text("\n".join(sums) + "\n", encoding="utf-8")
    assert "Phase 1 of this kit and head has not passed" in _failed(_start_row(row, 2))


def test_a_first_part_takes_an_older_receipt_away(tmp_path):
    row = _row(tmp_path)
    receipt = row / "out" / RECEIPT
    receipt.write_text(_receipt(row / "qualification", HEAD), encoding="utf-8")
    assert _failed(_start_row(row, 1)) == GUEST
    assert not receipt.exists()


@pytest.mark.parametrize("phase", ["", "0", "3"])
def test_a_kit_runs_in_its_two_parts_alone(tmp_path, phase):
    kit = _pack(tmp_path / "kit", HEAD)
    assert "ROW_PHASE 1 or 2" in _failed(_start_kit(tmp_path, kit, 1, ROW_PHASE=phase))


def test_a_second_part_without_a_kit_is_refused(tmp_path):
    script = tmp_path / "repo/runs/3709.ps1"
    script.parent.mkdir(parents=True)
    shutil.copy(SCRIPT, script)
    done = _pwsh("-File", str(script), cwd=tmp_path, RAGON_NATIVE_ARCHIVE_HEAD=HEAD, ROW_PHASE="2")
    assert "a restart belongs to a kit" in _failed(done)
