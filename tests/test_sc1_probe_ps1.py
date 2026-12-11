"""Conformance checks for the SC1 probe and its Windows adapter contracts."""

import re
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
PROBE = (ROOT / "scratch" / "sc1" / "sc1-probe.ps1").read_text(encoding="utf-8")
OWNER = (ROOT / "scratch" / "sc1" / "sc1-owner.ps1").read_text(encoding="utf-8")
GUARDS = (ROOT / "scratch/sc1/sc1-guards.ps1").read_text(encoding="utf-8")
DISTRO = (ROOT / "scratch/sc1/sc1-distro.ps1").read_text(encoding="utf-8")
DOC = (ROOT / "docs" / "dev" / "wsl-service-probe.md").read_text(encoding="utf-8")


def _function(src: str, name: str) -> str:
    start = src.index(f"function {name}")
    # Generated PowerShell in a here-string can contain its own top-level braces.
    body = re.sub(r'@"\n.*?^"@', '""', src[start:], flags=re.M | re.S)
    m = re.search(r"^}\s*$", body, re.M)
    assert m
    return body[: m.end()]


def test_scripts_stay_ascii_for_windows_powershell_5_1() -> None:
    assert all(script.isascii() for script in (PROBE, OWNER, GUARDS, DISTRO))


def test_cleanup_deletes_nothing_the_ledger_does_not_list() -> None:
    cleanup = _function(PROBE, "Phase-Cleanup")
    # no user, profile or folder is removed by a fixed name or a path substring
    assert "-match '\\\\RagonSc1'" not in cleanup and "LocalPath -match" not in cleanup
    assert "ledger" in cleanup and "owns nothing here" in cleanup
    for kind in ("service", "task", "user", "dir", "distro"):
        assert f'Owned "{kind}"' in cleanup, kind
    assert '"profile|*"' in cleanup
    # the SID, the host binary and the profile's SID are checked first
    assert "(Sid-Of $U) -ne $Want" in cleanup
    ver = _function(PROBE, "Variant-Verified")
    assert '$S.PathName -cne "`"$Host_`" service $V"' in ver
    assert "Assert-TaskAction" in ver and "$Actions.Count -ne 1" in GUARDS
    assert "$_.SID -eq $Sid" in cleanup
    # a user is removed only after the ledger check, never by a bare name
    assert cleanup.index("(Sid-Of $U) -ne $Want") < cleanup.index("Remove-LocalUser")


def test_setup_refuses_collisions_and_never_resets_a_foreign_password() -> None:
    setup = _function(PROBE, "Phase-Setup")
    assert "Assert-NoCollisions" in setup
    # the collision check runs before the first change (the base folder)
    assert setup.index("Assert-NoCollisions") < setup.index('Own "dir" $Base')
    guard = _function(PROBE, "Assert-NoCollisions")
    for what in ("local user", "Probe-TaskFolder", "Test-Path $Ledger", "Test-Path $Base"):
        assert what in guard, what
    assert "refusing to set up over resources this tool did not create" in guard
    # Set-LocalUser only in the branch of a user the guard let through as ledger-owned
    assert "Set-LocalUser" not in setup
    assert setup.index("New-LocalUser") < setup.index('Own "user" $U $Sid')


def test_host_processes_are_killed_only_when_they_are_ours() -> None:
    assert "taskkill.exe" not in PROBE
    assert "if (-not (Variant-Owned $V)) { return }" in _function(PROBE, "Stop-Variant")


def test_dry_run_never_writes_the_live_evidence_names() -> None:
    assert 'Join-Path $Ev "dryrun-$Stamp"' in OWNER
    # every evidence file goes through the stage's own folder
    assert 'Join-Path $Ev "$Name.txt"' not in OWNER
    assert re.findall(r'Join-Path \$Ev "[^"]*\.txt"', OWNER) == [
        'Join-Path $Ev "1-snapshot-before.txt"'
    ]
    assert "prev.txt" in OWNER
    assert "-not $DryRun -and (Test-Path $F)" in OWNER
    # the diff and the summary are written by Evidence-File, not by a fixed path
    assert 'Evidence-File "5-diff"' in OWNER and 'Evidence-File "4-summary"' in OWNER


def test_a_failed_step_or_native_command_stops_the_phase() -> None:
    step = _function(PROBE, "Step")
    assert "throw" in step.split("catch", 1)[1]
    native = _function(PROBE, "Native")
    assert "-not $AllowFail" in native and "throw" in native
    # the dispatch turns a stopped phase into a non-zero exit
    assert re.search(r"} catch {\s+Say \"FAILED phase[^\n]*\n\s+exit 1", PROBE)
    # only the probes whose exit code is the answer may fail
    assert 'Native "wsl.exe" @("--status") $true' in PROBE
    assert "Assert-Expected" in _function(PROBE, "Phase-Setup")
    assert "Assert-Expected" in _function(PROBE, "Phase-Start")


def test_only_marked_variants_may_be_refused_and_the_outcome_is_recorded() -> None:
    marked = re.findall(r'"([\w-]+)"\s+= @\{[^}]*MayRefuse = \$true', PROBE)
    assert marked == ["task-s4u", "task-virtual"]
    outcome = _function(PROBE, "Outcome")
    assert "refused|failed|skipped" in outcome and "MayRefuse" in outcome
    assert "outcomes.txt" in outcome
    # a task that is not there after registering is an OUTCOME line, not ordinary output
    assert 'Outcome $V "refused"' in PROBE and 'Outcome $V "registered"' in PROBE
    # the SYSTEM helper reports a timeout instead of an empty result and always unregisters itself
    helper = _function(PROBE, "Register-AsSystem")
    assert "no result within 60 s" in helper and "finally" in helper


def test_the_owner_stops_when_a_child_step_fails() -> None:
    run = _function(OWNER, "Run")
    assert "$Result.Code" in run and "throw" in run.split("$Result.Code", 1)[1]


def test_boot_verdict_uses_only_evidence_after_this_boot() -> None:
    after = _function(PROBE, "Phase-AfterBoot")
    assert "VERDICT" in after and "-le $Boot" in after and "-gt $Boot" in after
    assert "-gt 60" in after  # fresh heartbeat
    assert "$Up[$i] -le $Up[$i - 1]" in after  # rising distro uptime
    assert "identity.txt not written after this boot" in after and "session=$Sess" in after
    # the old unfiltered count and the unlabelled "first line" are gone
    assert "distro-alive lines after boot" not in OWNER
    assert "first payload line after boot" not in PROBE
    assert "^\\S+ VERDICT" in OWNER


def test_the_boot_set_includes_the_startup_task_under_the_service_identity() -> None:
    boot = re.search(r'\$Boot = "([^"]+)"', OWNER)
    assert boot
    assert boot.group(1).split(",") == [
        "svc-virtual",
        "svc-user",
        "task-user",
        "task-svc",
        "task-virtual",
    ]
    assert re.search(r'"task-virtual"\s+= @\{[^}]*NT SERVICE\\RagonSc1-svc-virtual', PROBE)


def test_the_doc_keeps_sc1_open_until_real_boot_evidence() -> None:
    assert "row SC1 stays open" in DOC
    assert "unattended-boot evidence" in DOC
    assert "same-account startup-task fallback" in DOC
    assert "ledger" in DOC and "dryrun-" in DOC and "VERDICT" in DOC


def test_stop_delete_and_unregister_verify_the_exact_principal_and_action_first() -> None:
    ver = _function(PROBE, "Variant-Verified")
    assert "StartName" in ver and "run $V" in ver and "service $V" in ver
    assert "Principal.UserId" in GUARDS and "Assert-TaskAction" in ver
    stop = _function(PROBE, "Stop-Variant")
    assert stop.index("Variant-Verified") < stop.index("Stop-Service") < len(stop)
    assert stop.index("Variant-Verified") < stop.index("Stop-ScheduledTask")
    cleanup = _function(PROBE, "Phase-Cleanup")
    assert cleanup.count("Variant-Verified") >= 3


def test_the_task_folder_is_removed_only_when_this_tool_created_it() -> None:
    assert "Ensure-TaskFolder" in _function(PROBE, "Phase-Setup")
    ensure = _function(GUARDS, "Ensure-TaskFolder")
    assert ensure.index(".CreateFolder(") < ensure.index('Own "taskfolder"')
    cleanup = _function(PROBE, "Phase-Cleanup")
    assert 'Owned "taskfolder"' in cleanup
    assert cleanup.index('Owned "taskfolder"') < cleanup.index("Remove-OwnedTaskFolder")


def test_the_snapshot_uses_an_exclusive_temp_folder_and_checks_secedit() -> None:
    snap = _function(PROBE, "Phase-Snapshot")
    assert "sc1-secpol.inf" not in snap and "NewGuid" in snap
    assert "-ItemType Directory" in snap and "$Export.Code -ne 0" in snap and "throw" in snap
    assert "Remove-Item -Recurse -Force $TmpDir" in snap


def test_the_boot_verdict_checks_sid_session_and_unattended_state() -> None:
    after = _function(PROBE, "Phase-AfterBoot")
    for needle in (
        '$Id["sid"]',
        "Variant-Sid",
        '$Id["session"] -ne "0"',
        '$Id["interactive"]',
        '$Id["admin"]',
        "Boot-History",
    ):
        assert needle in after, needle


def test_a_distribution_is_owned_only_after_its_account_imported_it() -> None:
    setup = _function(PROBE, "Phase-Setup")
    assert 'Own "distro" "SC1-$V"' not in setup
    assert 'Own "distro" "SC1-$V" "$Vhdx|$Reg"' in _function(PROBE, "Confirm-Distro")
    assert "import exit 0" in _function(PROBE, "Confirm-Distro")
    dv = _function(PROBE, "Distro-Verified")
    assert "Owned-Extra" in dv and "Find-Registration" in dv
    cleanup = _function(PROBE, "Phase-Cleanup")
    assert "Distro-Verified" in cleanup and "unverified installation contents" in cleanup


def test_the_doc_lists_the_required_results_as_not_obtained() -> None:
    assert "Unattended WSL2 result" in DOC and "Same-account startup-task fallback result" in DOC
    assert DOC.count("NOT OBTAINED") >= 2


def test_guarded_operations_use_the_current_account_at_dispatch() -> None:
    check = _function(DISTRO, "Invoke-DistroOperation")
    assert (
        check.index("Current-Sid") < check.index("Find-Registration") < check.index("--unregister")
    )
    assert "-Registration $Reg" in _function(PROBE, "Distro-Command")
    assert "Distro-Command $V 'Unregister'" in _function(PROBE, "Unregister-Text")
    assert "-Force -ErrorAction" not in _function(PROBE, "Register-AsSystem")
    assert "$env:WSL_UTF8 =" not in PROBE


@pytest.mark.skipif(
    shutil.which("pwsh") is None, reason="PowerShell is required for executable stand-ins"
)
def test_ownership_audit_and_registration_with_standins(tmp_path: Path) -> None:
    run = subprocess.run(
        [
            "pwsh",
            "-NoProfile",
            "-File",
            str(ROOT / "tests/fixtures/sc1_probe.ps1"),
            str(ROOT / "scratch/sc1"),
            str(tmp_path),
        ],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert run.returncode == 0, run.stderr
    assert "negative cases passed" in run.stdout
