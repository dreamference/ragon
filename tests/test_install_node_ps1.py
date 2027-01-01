"""install.ps1 -Role node: what Linux can check about it without running PowerShell.

The logic itself runs in tests/windows/install-node.tests.ps1 (temp prefix, fake sc.exe, icacls
and ragon), which windows.yml runs under Windows PowerShell 5.1. The installer fit entry-point
tests exercise elevation and uninstall ordering. Here: the script stays ASCII,
the node's checks come before anything is placed, the state table matches the Rust one, and the
record install.ps1 writes is the one `ragon update` (ragon-rs/src/node_update.rs) reads.
"""

import json
import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.ps1").read_text(encoding="utf-8")
NODE_UPDATE = (ROOT / "ragon-rs" / "src" / "node_update.rs").read_text(encoding="utf-8")
LOCATOR = ROOT / "ragon-rs" / "node-locator" / "src" / "lib.rs"
INSTALLER_FLOW = ROOT / "tests" / "windows" / "install-fit.tests.ps1"
PROOF_HARNESS = ROOT / "tests" / "windows" / "node-proof.ps1"


def _find_pwsh() -> str | None:
    env_pwsh = os.environ.get("RAGON_TEST_PWSH")
    if env_pwsh and Path(env_pwsh).is_file():
        return env_pwsh
    return shutil.which("pwsh")


def test_install_ps1_stays_ascii_for_windows_powershell_5_1() -> None:
    assert INSTALL.isascii()


def test_the_role_parameter_is_client_or_node_and_defaults_to_the_client() -> None:
    assert re.search(r'\[ValidateSet\("client", "node"\)\]\[string\]\$Role = "client"', INSTALL)


def test_the_node_needs_a_signed_release_and_the_engine_zip_is_checked_before_anything_is_placed() -> (
    None
):
    check = INSTALL.index("the node role needs a signed release")
    zip_check = INSTALL.index(
        "does not match its checksum in SHA256SUMS; nothing was installed.", check
    )
    place = INSTALL.index("# -- install ----")
    assert check < zip_check < place
    assert "if ($null -eq $Signed)" in INSTALL[check - 120 : check]


def test_the_service_is_made_by_the_supervisor_from_the_program_files_copy() -> None:
    assert '"server", "install", "--name", $NodeServiceName' in INSTALL
    assert 'Ragon = (Join-Path $NodePaths.Bin "ragon.exe")' in INSTALL
    assert r"NT SERVICE\ragon-node" in INSTALL


def test_the_ps_state_table_is_the_rust_one() -> None:
    rust = LOCATOR.read_text(encoding="utf-8") if LOCATOR.exists() else ""
    if "pub fn table()" not in rust:
        return  # the state layout lands in its own branch (win-node-state-layout)
    table = rust[rust.index("pub fn table()") :]
    table = table[: table.index("\n    }\n")]
    words = {
        "System": "SYSTEM",
        "Administrators": "ADMINS",
        "Service": "SERVICE",
        "Job": "JOB",
        "Sandbox": "SANDBOX",
    }
    access = {"Full": "F", "Modify": "M", "ReadExecute": "RX", "Read": "R"}
    rust_rows = set()
    for item in ("Root", "Models", "NodeId", "Advert", "Jobs"):
        for who in ("System", "Administrators", "Service"):
            rust_rows.add(
                (item, words[who], {"System": "F", "Administrators": "F", "Service": "M"}[who])
            )
    for match in re.finditer(r"rows\.push\(rule\((\w+), (\w+), (\w+)\)\);\n", table):
        item, who, level = match.groups()
        if who in ("System", "Administrators", "Service") and item not in (
            "Root",
            "Models",
            "NodeId",
            "Advert",
            "Jobs",
        ):
            continue
        rust_rows.add((item, words[who], access[level]))
    ps = INSTALL[INSTALL.index("function Get-NodeAclTable") :]
    ps = ps[: ps.index("return $Rows")]
    ps_rows = {
        tuple(m.groups()) for m in re.finditer(r'\$Rows \+= , @\("(\w+)", "(\w+)", "(\w+)"\)', ps)
    }
    # the first block of the PS table is a loop over the five items with the three base rows
    for item in ("Root", "Models", "NodeId", "Advert", "Jobs"):
        ps_rows |= {(item, "SYSTEM", "F"), (item, "ADMINS", "F"), (item, "SERVICE", "M")}
    assert ps_rows == rust_rows


@pytest.mark.parametrize(
    ("path", "end", "expected"),
    [
        (
            "docs/dev/desktop.md",
            "The output is one JSON line",
            "Windows accounts need read access to",
        ),
        (
            "ragon-rs/src/auth/commands.rs",
            "fn public_node_id()",
            "only accounts permitted by the node-id ACL can read it via [`own_node_id`]",
        ),
    ],
    ids=["desktop-docs", "launcher-comment"],
)
def test_windows_locality_text_describes_restricted_node_id_access(
    path: str, end: str, expected: str
) -> None:
    """The Windows installer strips inherited access to node-id (#2949)."""
    before, _, _ = (ROOT / path).read_text(encoding="utf-8").partition(end)
    assert expected in before.split("\n")[-1 if path.endswith(".md") else -2]


def test_the_record_install_ps1_writes_is_what_ragon_update_reads() -> None:
    writer = INSTALL[INSTALL.index("function Save-NodeRecord") :]
    writer = writer[: writer.index("\n}\n")]
    written = set(re.findall(r'"(\w+)=\$', writer))
    read = set(re.findall(r'field\("(\w+)"\)', NODE_UPDATE))
    assert read <= written, (read, written)


def test_the_engine_asset_is_named_the_same_in_the_script_and_the_updater() -> None:
    assert "ragon-engine-$($Tag.TrimStart('v'))-windows-gfx1151.zip" in INSTALL
    assert 'format!("ragon-engine-{}-windows-gfx1151.zip"' in NODE_UPDATE


def test_windows_yml_runs_the_node_installer_tests() -> None:
    workflow = (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    assert r"tests\windows\install-node.tests.ps1" in workflow


def test_the_fallback_uninstall_revokes_the_counters_grant_as_the_supervisor_does() -> None:
    counters = (ROOT / "ragon-rs" / "supervisor" / "src" / "counters.rs").read_text(
        encoding="utf-8"
    )
    for text in (INSTALL, counters):
        assert "S-1-5-32-558" in text
        assert "S-1-5-80-" in text and "ToUpperInvariant()" in text and "ToUInt32($" in text
    assert "& $Hooks.RevokeCounters $NodeServiceName" in INSTALL


def test_no_path_leaves_the_machine_path_alone_for_the_node_too() -> None:
    hooks = INSTALL.index("$NodeHooks = @{")
    override = INSTALL.index("if ($NoPath) {", hooks)
    assert INSTALL.index("$NodeHooks.AddPath = {", override) < INSTALL.index(
        "Install-RagonNode $NodePaths", override
    )
    assert "add $Dir to the machine PATH before pairing" in INSTALL


def test_the_node_web_home_is_closed_before_its_advert_is_written() -> None:
    """The web home holds the node's keys: closed like the night folders, then written."""
    web = re.search(r"function Get-NodeWebCommand\(.*?\n}\n", INSTALL, re.S)
    assert web is not None
    body = web.group(0)
    assert (
        '"/inheritance:r"' in body
        and "S-1-5-18:(OI)(CI)(F)" in body
        and "S-1-5-32-544:(OI)(CI)(F)" in body
    )
    assert "RagonJob" not in body and "Sandbox" not in body
    # One command, assigned (a foreach over it would run icacls once per argument).
    assert "foreach ($Command in (Get-NodeWebCommand" not in INSTALL
    assert "$Command = Get-NodeWebCommand $Paths $Service" in INSTALL
    closed = INSTALL.index("Close-NodeWebHome $Paths $Tools $NodeServiceAccount")
    assert (
        closed
        < INSTALL.index("Set-NodeWeb $Paths $Web | Out-Null")
        < INSTALL.index('Invoke-NodeNative $Tools.Sc @("start", $NodeServiceName)')
    )


def test_the_web_settings_are_checked_before_anything_is_placed() -> None:
    for name in ("[switch]$NoWeb", '[string]$WebPrimary = ""', '[string]$WebPrimaryUrl = ""'):
        assert name in INSTALL
    checked = INSTALL.index("$WebProblem = Test-NodeWebSettings $NodeWeb")
    assert checked < INSTALL.index("$Healthy = Install-RagonNode $NodePaths")
    # The advert is the file `ragon web` reads on every platform.
    assert "web\\.config\\dreamference" in INSTALL and '"node-advertise.json"' in INSTALL


def test_the_default_engine_args_name_the_folders_a_model_copy_makes() -> None:
    """With no -EngineArgs the node's engine uses the folders `node sync-model` creates.

    One per repository of ragon-rs/vectors/model-sync-folders.json, named after it.
    """
    import json

    vector = json.loads(
        (ROOT / "ragon-rs" / "vectors" / "model-sync-folders.json").read_text(encoding="utf-8")
    )
    repos = [f["repo"] for f in vector["folders"]]
    table = INSTALL[INSTALL.index("$DefaultModelFolders = @{") :]
    table = table[: table.index("}")]
    named = dict(re.findall(r'(\w+) = "([^"]+)"', table))
    assert named["Served"] == repos[0]
    assert [named["Model"], named["Draft"], named["SparseHead"]] == [
        r.split("/")[-1] for r in repos
    ]
    assert (
        "if ($EngineArgs.Count -eq 0) { $EngineArgs = Get-DefaultEngineArgs $NodePaths.Models $Port }"
        in INSTALL
    )
    assert "not built yet" not in INSTALL[INSTALL.index('Say "Weights:') :][:300]


def test_uninstall_removes_firewall_rules_only_through_a_hook() -> None:
    """The installer's tests run on real nodes: a direct removal would delete the live rules."""
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    body = body[: body.index("\n}\n")]
    assert "& $Hooks.RemoveFirewall" in body
    assert "Remove-NetFirewallRule" not in body


def test_uninstall_removes_the_firewall_rules_also_after_the_supervisors_own_uninstall() -> None:
    """#1431: the ragon.exe of a rolled back node succeeds and leaves the rules it does not know."""
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    body = body[: body.index("\n}\n")]
    fallback = body[body.index("    if (-not $Done) {") :]
    fallback, after = fallback.split("\n    }\n", 1)
    assert "RemoveFirewall" not in fallback
    call = after[
        after.index("\n    & $Hooks.RemoveFirewall @(") : after.index('$Removed += "service"')
    ]
    for rule in ("mDNS", "Web", "TCP", "Front", "Link"):
        assert f'"Ragon-Node-$NodeServiceName-{rule}"' in call


def test_uninstall_removes_the_job_service_also_after_the_supervisors_own_uninstall() -> None:
    """#1509: the ragon.exe of a rolled back node succeeds and leaves the service it does not know."""
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    body = body[: body.index("\n}\n")]
    fallback = body[body.index("    if (-not $Done) {") :]
    fallback, after = fallback.split("\n    }\n", 1)
    assert "JobService" not in fallback
    removal = after[: after.index('$Removed += "service"')]
    assert "Test-NodeJobService $NodeServiceName $Ragon" in removal
    assert "$Work $Paths.Rescue)" in removal
    assert 'foreach ($Work in @("jobs", "night"))' in removal
    assert '@("delete", "$NodeServiceName-$Work")' in removal


def test_the_owner_of_the_night_service_is_known_before_its_account_gets_a_right() -> None:
    """#1441: a service of that name can be another program's, also under a version that makes none."""
    body = INSTALL[INSTALL.index("function Install-RagonNode") :]
    body = body[: body.index("\n}\n")]
    check = body.index("$NightIsOurs = $Night -and (Test-NodeJobService $NodeServiceName")
    account = body.index('$NightAccount = if ($NightIsOurs) { "$NodeServiceAccount-night" }')
    assert check < account < body.index("Get-NodeNightCommands $Paths $NightAccount")
    assert '"night" $Paths.Rescue)' in body[check:account]
    assert body.count("$NodeServiceAccount-night") == 1


def test_uninstall_removes_the_advisors_stage_that_runs_from_this_node() -> None:
    """Its key and its open port would stay behind, and a program that runs cannot be deleted."""
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    body = body[: body.index("\n}\n")]
    own = body.index("$Advisor.Line.IndexOf($Ragon, [StringComparison]::OrdinalIgnoreCase) -ge 0")
    assert own < body.index('@("stop", "RagonAdvisor")') < body.index('@("delete", "RagonAdvisor")')
    assert body.index('@("delete", "RagonAdvisor")') < body.index('@("server", "uninstall"')
    # The folder has the engine's log, which is open until the program has ended: after the programs.
    assert body.index("Remove-NodeTree $Paths.Root") < body.index(
        'Remove-NodeTree (Join-Path $env:SystemRoot "RagonAdvisor")'
    )
    assert body.count("if ($AdvisorHere) {") == 2, "the stage of another node's folder stays"
    assert '& $Hooks.RemoveFirewall @("Ragon-Advisor-Link")' in body


def test_uninstall_takes_update_rollback_back_before_it_changes_anything() -> None:
    """Its program folder is closed to every writer, so a removal would end halfway (tracker #1254)."""
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    steps = [line.strip() for line in body.splitlines()[1:] if not line.strip().startswith("#")]
    # Only what ends the folder's running programs comes before it, which writes nothing there (#3742).
    assert steps[:2] == ["Stop-NodeProcesses $Paths $Hooks", "Remove-NodeRollback $Paths $Tools"]
    undo = INSTALL[INSTALL.index("function Remove-NodeRollback") :]
    undo = undo[: undo.index("\n}\n")]
    assert '$Paths.Rescue @("--undo", "--yes")' in undo and "throw" in undo
    rescue = (ROOT / "ragon-rs/update-rollback/src/cli.rs").read_text()
    assert "--undo [--yes]" in rescue
    folders = (ROOT / "ragon-rs/update-rollback/src/platform.rs").read_text()
    for name in ("Ragon-Generations", "Ragon-Update"):
        assert f'join("{name}")' in folders and f"{name}\\" in INSTALL


def test_the_phone_hint_names_a_real_command_on_the_nodes_own_copy() -> None:
    # `ragon web --lan` is not a command (the web CLI wants start or serve), and the ragon on the
    # installer shell's PATH is the client copy, which the program-scoped TCP 3100 rule does not
    # admit: the hint names `web start --lan` on $NodeTools.Ragon, the copy the rule names.
    hint = next(
        line for line in INSTALL.splitlines() if "A phone or browser on this network" in line
    )
    assert "& '$($NodeTools.Ragon)' web start --lan" in hint
    assert not [
        line for line in INSTALL.splitlines() if "Say " in line and "ragon web --lan" in line
    ]


def test_the_night_shift_task_is_registered_before_the_start_and_removed_before_the_service() -> (
    None
):
    install = INSTALL[INSTALL.index("function Install-RagonNode(") :]
    install = install[: install.index("function Uninstall-RagonNode(")]
    closed = install.index("Get-NodeNightCommands $Paths")
    register = install.index("Set-NodeNightTimer $Paths $Tools")
    assert closed < register < install.index('@("start", $NodeServiceName)')
    uninstall = INSTALL[INSTALL.index("function Uninstall-RagonNode(") :]
    remove = uninstall.index("Remove-NodeNightTimer $Paths $Tools $Hooks")
    assert remove < uninstall.index('"server", "uninstall"')
    timer = (ROOT / "ragon-rs" / "src" / "night_timer.rs").read_text(encoding="utf-8")
    queue = (ROOT / "ragon-rs" / "src" / "night_node.rs").read_text(encoding="utf-8")
    assert 'const TIMER: &str = "scheduled-task";' in queue
    for owned in ("Ragon-Night-Shift", "Ragon Night Shift"):
        assert owned in timer and owned in INSTALL


def test_the_release_artifact_proof_harness_stays_ascii_and_powershell_5_1_compatible() -> None:
    text = PROOF_HARNESS.read_text(encoding="utf-8")
    assert text.isascii()
    for line in text.splitlines():
        code = line.split(" #", 1)[0].rstrip()
        if not code.strip() or code.lstrip().startswith("#"):
            continue
        assert "??" not in code and "?." not in code, code
        assert "&&" not in code and "||" not in code, code
        assert "-Parallel" not in code, code
        if re.search(r"Invoke-(WebRequest|RestMethod)\b", code, re.IGNORECASE):
            assert "-UseBasicParsing" in code, code


def test_failed_install_over_kept_state_removes_newly_created_node_id_and_web_home() -> None:
    install = INSTALL[INSTALL.index("function Install-RagonNode(") :]
    install = install[: install.index("function Uninstall-RagonNode(")]
    assert "$NewNodeId = -not (Test-Path -LiteralPath $Paths.NodeId)" in install
    assert "$NewWebHome = -not (Test-Path -LiteralPath $WebHome)" in install
    caught = install[install.index("} catch {") :]
    assert "if ($NewNodeId -and (Test-Path -LiteralPath $Paths.NodeId))" in caught
    assert (
        "if ($NewWebHome -and (Test-Path -LiteralPath $WebHome)) { Remove-NodeTree $WebHome }"
        in caught
    )


def _run_proof_harness(tmp_path: Path, args: list[str]) -> subprocess.CompletedProcess[str]:
    pwsh = _find_pwsh()
    assert pwsh is not None
    env = dict(
        os.environ,
        USERPROFILE=str(tmp_path / "profile"),
        DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1",
        # pwsh on Windows else leaves telemetry.uuid in the home the harness takes stock of.
        POWERSHELL_TELEMETRY_OPTOUT="1",
    )
    (tmp_path / "profile").mkdir(parents=True, exist_ok=True)
    return subprocess.run(
        [pwsh, "-NoProfile", "-File", str(PROOF_HARNESS), *args],
        capture_output=True,
        text=True,
        timeout=180,
        env=env,
    )


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_release_artifact_proof_harness_fixture_and_negative_contract(tmp_path: Path) -> None:
    record_file = tmp_path / "proof-bundle.json"
    done = _run_proof_harness(tmp_path, ["-Mode", "fixture", "-RecordPath", str(record_file)])
    assert done.returncode == 0, done.stdout + done.stderr
    assert record_file.is_file()

    bundle: dict[str, Any] = json.loads(record_file.read_text(encoding="utf-8"))
    assert bundle["artifacts"]["signature_verified"] is True
    assert bundle["install"]["service_health"]["http_status"] == 200
    assert bundle["induced_failure"]["exit_code"] != 0
    assert bundle["induced_failure"]["pre_inventory"] == bundle["induced_failure"]["post_inventory"]

    graded = _run_proof_harness(tmp_path, ["-Mode", "grade", "-RecordPath", str(record_file)])
    assert graded.returncode == 0, graded.stdout + graded.stderr

    def assert_grade_rejects(name: str, mutator: Any, expected: str) -> None:
        broken = json.loads(record_file.read_text(encoding="utf-8"))
        mutator(broken)
        broken_path = tmp_path / f"broken-{name}.json"
        broken_path.write_text(json.dumps(broken), encoding="utf-8")
        res = _run_proof_harness(tmp_path, ["-Mode", "grade", "-RecordPath", str(broken_path)])
        assert res.returncode != 0, f"{name} unexpectedly passed: {res.stdout}"
        assert expected in (res.stdout + res.stderr), (name, res.stdout, res.stderr)

    assert_grade_rejects(
        "missing-health",
        lambda b: b["install"].pop("service_health"),
        "missing 'install.service_health'",
    )
    assert_grade_rejects(
        "skipped-health",
        lambda b: b["install"]["service_health"].update({"skipped": True}),
        "service_health check was skipped",
    )
    assert_grade_rejects(
        "non200-health",
        lambda b: b["install"]["service_health"].update({"http_status": 503}),
        "HTTP probe must return 200",
    )
    assert_grade_rejects(
        "empty-health-body",
        lambda b: b["install"]["service_health"].update({"http_body": "{}"}),
        "no model entry",
    )
    assert_grade_rejects(
        "wrong-health-artifact",
        lambda b: b["install"]["service_health"].update({"engine_artifact_sha256": "0" * 64}),
        "engine_artifact_sha256",
    )
    assert_grade_rejects(
        "skipped-failure",
        lambda b: b["induced_failure"].update({"skipped": True}),
        "induced_failure check was skipped",
    )
    assert_grade_rejects(
        "missing-post-inventory",
        lambda b: b["induced_failure"].pop("post_inventory"),
        "post-failure inventory is missing",
    )
    assert_grade_rejects(
        "service-drift",
        lambda b: b["induced_failure"]["post_inventory"].update({"service_present": True}),
        "inventory drift on 'service_present'",
    )
    assert_grade_rejects(
        "lost-user-data",
        lambda b: b["induced_failure"]["post_inventory"]["preserved_files"].pop(
            "programdata/models/kept-weights.bin"
        ),
        "pre-existing file missing after failure",
    )
    assert_grade_rejects(
        "leftover-node-id",
        lambda b: b["induced_failure"]["post_inventory"]["preserved_files"].update(
            {"programdata/node-id": "1" * 64}
        ),
        "leftover file remained after failed install",
    )


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_release_artifact_proof_harness_self_checks_pass(tmp_path: Path) -> None:
    done = _run_proof_harness(tmp_path, ["-Mode", "checks"])
    assert done.returncode == 0, done.stdout + done.stderr
    res = re.search(r"(\d+) of (\d+) proof-harness checks passed", done.stdout)
    assert res is not None and int(res.group(1)) == int(res.group(2)) > 0


def test_windows_node_install_reads_the_user_pairing_switch_and_undo_bypasses_download() -> None:
    # Asked of the ragon.exe this run placed, and also after "Add to my cluster" (tracker #385).
    reader = '$PairingV2 = Test-NodeSshConsentEnabled (Join-Path $InstallDir "ragon.exe")\n'
    assert reader in INSTALL.replace("\r\n", "\n")
    reader = reader.rstrip()
    assert "Enabled = { param($Program) Test-NodeSshConsentEnabled $Program }" in INSTALL
    call = INSTALL.index("$Healthy = Install-RagonNode $NodePaths", INSTALL.index(reader))
    assert INSTALL[call : INSTALL.index("\n", call)].endswith("$NodeWeb $PairingV2")
    fetch = INSTALL.index("$Release = Invoke-RestMethod")
    assert INSTALL.index("if (-not ($Uninstall -or $UndoSsh))") < fetch
    undo = INSTALL.index("if ($UndoSsh) {")
    assert (
        "Remove-NodeSshConsent $NodePaths.SshConsent $NodeHooks.SshControl"
        in INSTALL[undo : INSTALL.index("if ($Uninstall)", undo)]
    )


def test_windows_node_undo_rejects_preview_before_the_dry_run() -> None:
    undo_guard = INSTALL.index("if ($UndoSsh -and ($Uninstall -or $RemoveData -or $WhatIf))")
    assert undo_guard < INSTALL.index("if ($WhatIf) {")


def test_windows_node_install_keeps_legacy_ssh_and_consent_paths_exclusive() -> None:
    install = INSTALL[INSTALL.index("function Install-RagonNode") :]
    install = install[: install.index("function Uninstall-RagonNode")]
    assert "if (-not $PairingV2 -and $SshdConfig -and (Set-NodeSshdBlock" in install
    assert "if (-not $HasJobUser -and (-not $PairingV2 -or $SshPrior))" in install
    assert "if ($SshPrior) {\n            Invoke-NodeSshConsent" in install


def test_windows_node_install_offers_the_pairing_request_and_then_forgets_the_password() -> None:
    call = "Invoke-NodePairingRequest $PairingV2 $NodePaths.SshConsent $NodeTools.Ragon $script:NodeJobPassword"
    assert INSTALL.count(call) == 1
    after = INSTALL[INSTALL.index(call) :]
    assert [line.strip() for line in after.splitlines()[1:3]] == [
        "}",
        '$script:NodeJobPassword = ""',
    ]
    # The words are the launcher's own.
    request = (ROOT / "ragon-rs" / "src" / "node_request.rs").read_text(encoding="utf-8")
    assert '"--switched-on" =>' in request
    assert "node request --switched-on" in INSTALL and "node request --switched-on" in request


def test_the_node_installer_asks_the_question_of_every_installer_in_the_same_words() -> None:
    # The branches run in tests/windows/install-node.tests.ps1 (Test-InstallKind) on Windows.
    words = json.loads((ROOT / "contracts/install-question.json").read_text(encoding="utf-8"))
    body = INSTALL.split("function Get-NodeKindWords {", 1)[1].split("\n}", 1)[0]
    shown = {
        key: text.replace("''", "'")
        for key, text in re.findall(r"^\s+(\w+) = '(.*)'\r?$", body, re.MULTILINE)
    }
    # A primary with nodes is Linux only; `ragon node request --join` and the desktop app say the rest.
    rest = {"first_note", "grow_note", "found", "none_found", "offer_first", "finish"}
    assert set(words) - set(shown) == rest
    request = (ROOT / "ragon-rs/remote-node/src/pairing_request.rs").read_text(encoding="utf-8")
    for key in ("found", "none_found", "offer_first"):
        assert f'const {key.upper()}: &str = "{words[key]}";' in request
    assert shown == {key: words[key] for key in shown}
    # A Windows machine works alone: the advice for a primary is not for it (FRONTDOOR 2.1.1).
    assert "The first node is the primary" not in INSTALL


def test_the_question_comes_after_the_checks_and_the_request_after_the_install() -> None:
    order = [
        "if ($Uninstall) {",
        # Complete but for the pairing: passes the checks, which refuse an installed node (#1572).
        "$NodeResumes = $NodeWaits -and (Get-NodeInstallKind ",
        "$Problems = @(if (-not $NodeResumes) { Test-NodePreflight ",
        '"the node cannot be installed: "',
        '$NodeKind = if ($NodeResumes) { "join" } else { Get-NodeInstallKind ',
        '$Required = @("ragon", "codex-code-mode-host")',
        # Its engine is not fetched again.
        'if ($Role -eq "node" -and -not $NodeResumes) {\n        if ($null -eq $Signed)',
        # This release's client is in place before it is asked for the switch (#385).
        'Replace-ClientBinary (Join-Path $Work "$Name.exe")',
        'Invoke-NodeJoin $NodePaths.SshConsent $NodeTools.Ragon "" $NodeHooks.SshControl'
        ' $NodeJoinFile (Join-Path $InstallDir "ragon.exe")',
        "$PairingV2 = Test-NodeSshConsentEnabled",
        "$Healthy = Install-RagonNode ",
        "$NodeKind = Invoke-NodeJoin $NodePaths.SshConsent $NodeTools.Ragon $script:NodeJobPassword",
        "try { Save-NodeInstallKind $NodeKindFile $NodeKind }",
    ]
    text = INSTALL.replace("\r\n", "\n")
    places = [text.find(step) for step in order]
    assert -1 not in places and places == sorted(places)
    assert "Remove-Item -Force -LiteralPath $NodeKindFile, $NodeJoinFile" in INSTALL


def test_the_look_for_a_primary_is_made_in_the_installers_own_console() -> None:
    # The question needs a terminal at both ends: a captured or piped program has none.
    body = INSTALL.split("function Invoke-NodeLook(", 1)[1].split("\n}", 1)[0]
    assert "-NoNewWindow -Wait -PassThru" in body and "| Out-" not in body
    assert "Look = { param($Program, $Words) Invoke-NodeLook $Program $Words }" in INSTALL


def test_only_the_uninstall_removes_the_primarys_watchdog() -> None:
    """Tracker #2072: it stayed behind as a service of the system account, with its program."""
    assert "$NodeSshdConfig ([bool]$RemoveData) $true\n" in INSTALL
    # The clean-up of an install that failed: the watchdog did not come with it.
    assert "Uninstall-RagonNode $Paths $Tools $Hooks $SshdConfig $NewState | Out-Null" in INSTALL
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    body = body[: body.index("\n}\n")]
    assert body.index("Remove-NodeWatchdog") < body.index('"server", "uninstall"')
    service = (ROOT / "ragon-rs/watchdog/src/windows/install.rs").read_text()
    names = (ROOT / "ragon-rs/watchdog/src/service.rs").read_text() + service
    for name in ("Ragon-Primary-Watchdog", "ragon-primary-watchdog"):
        assert name in names and name in INSTALL


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_the_uninstall_ends_the_node_folder_s_programs_before_it_removes_anything() -> None:
    """A web page that runs from the folder is ended first (tracker #3742); the process list is stood in for."""
    pwsh = _find_pwsh()
    assert pwsh is not None
    harness = Path(__file__).parent / "windows" / "install-node.tests.ps1"
    command = [pwsh, "-NoProfile", "-File", str(harness), "-ProcessesOnly"]
    done = subprocess.run(command, capture_output=True, text=True, timeout=600)
    assert done.returncode == 0, done.stdout + done.stderr


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_the_process_fixture_reports_an_unavailable_install_link() -> None:
    pwsh = _find_pwsh()
    assert pwsh is not None
    harness = Path(__file__).parent / "windows" / "install-node.tests.ps1"
    command = [
        pwsh,
        "-NoProfile",
        "-File",
        str(harness),
        "-ProcessesOnly",
        "-UnavailableProcessLink",
    ]
    done = subprocess.run(command, capture_output=True, text=True, timeout=60)
    if done.returncode and not (
        "process 10 " in done.stderr and "the real place of " in done.stderr
    ):
        pytest.fail(done.stdout + done.stderr)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "SKIP node process checks: the fixture link cannot expose ragon.exe" in done.stdout


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_node_uninstall_stops_its_public_web_service_before_removing_tree() -> None:
    """Remove only the node-owned service, before removing its distribution."""
    pwsh = _find_pwsh()
    assert pwsh is not None
    harness = Path(__file__).parent / "windows" / "install-node.tests.ps1"
    command = [pwsh, "-NoProfile", "-File", str(harness), "-PublicServiceOnly"]
    done = subprocess.run(command, capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, done.stdout + done.stderr


NODE_CASES = Path(__file__).parent / "windows" / "install-node.tests.ps1"
LATE_SSH_CHECK = "ok   a late SSH failure puts the replaced models back"
SSH_CONSENT_CHECKS = (
    "ok   the validated content contains the new block and is installed",
    "ok   undo removes only the owned SSH configuration and receipt",
)
UNRELATED_CHECKS = (
    "uninstall keeps the model weights",
    "the recorded choice path round-trips",
    "failed publication keeps the launcher at its original path",
)


def test_the_ssh_groups_are_chosen_before_the_cases_every_run_makes() -> None:
    """`-LateSshOnly` and `-SshConsentOnly` run their own group alone (tracker #5929, #5930)."""
    lines = NODE_CASES.read_text(encoding="utf-8").splitlines()
    every_run = [
        "if (-not $Regression -or $Regression -eq 5609) { Test-KeepDataUninstall }",
        "if (-not $Regression -or $Regression -eq 5627) { Test-UnicodeNodeRecord }",
        "if (-not $Regression -or $Regression -eq 5620) { Test-ClientPublishFailure }",
    ]
    order = ["if ($LateSshOnly) {", "if ($SshConsentOnly) {", *every_run, "if ($Regression) {"]
    places = [lines.index(line) for line in order]
    assert places == sorted(places)
    # Nothing is called between the first group's switch and the end of the second one but the groups.
    between = [
        line.strip() for line in lines[places[0] : places[2]] if line.strip().startswith("Test-")
    ]
    assert between == [
        "Test-LateSshModelRollback",
        "Test-SshConsent",
        "Test-SshdRemoval",
        "Test-PairingRequest",
    ]


def _node_cases(*switches: str) -> str:
    pwsh = _find_pwsh()
    assert pwsh is not None
    command = [pwsh, "-NoProfile", "-File", str(NODE_CASES), *switches]
    done = subprocess.run(command, capture_output=True, text=True, timeout=600)
    assert done.returncode == 0, done.stdout + done.stderr
    return done.stdout


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_each_ssh_switch_reports_its_own_checks_and_no_others() -> None:
    """The group's own assertions are in the output; the other group's and the unrelated ones are not."""
    late, consent = _node_cases("-LateSshOnly"), _node_cases("-SshConsentOnly")
    assert LATE_SSH_CHECK in late
    for check in SSH_CONSENT_CHECKS:
        assert check in consent
        assert check not in late
    assert LATE_SSH_CHECK not in consent
    for check in UNRELATED_CHECKS:
        assert check not in late
        assert check not in consent


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
@pytest.mark.parametrize(
    ("number", "check"),
    [
        ("5609", "ok   uninstall keeps the model weights"),
        ("5627", "ok   the recorded choice path round-trips"),
        ("5620", "ok   failed publication keeps the launcher at its original path"),
    ],
)
def test_a_regression_number_still_picks_its_own_case(number: str, check: str) -> None:
    """The switches in front of them leave `-Regression N` as it was."""
    output = _node_cases("-Regression", number)
    assert check in output
    assert "regression checks passed" in output
    assert LATE_SSH_CHECK not in output


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
@pytest.mark.parametrize("number", ["5004", "4764"])
def test_an_install_settles_kept_models_and_leaves_the_environment_alone(number: str) -> None:
    """Tracker #5004 with #4764: a reinstall over kept data, and the notice of a changed PATH."""
    assert "regression checks passed" in _node_cases("-Regression", number)


def test_a_command_s_status_is_not_written_as_the_number_of_a_stream() -> None:
    """`echo 1> file` is "stream 1 goes to the file" for cmd: the file is empty, the status lost (tracker #3737)."""
    for script in [*sorted((ROOT / "tests" / "windows").glob("*.ps1")), ROOT / "install.ps1"]:
        text = script.read_text(encoding="utf-8")
        assert not re.search(r"%errorlevel%\s?>|!errorlevel!\s?>", text, re.IGNORECASE), script.name


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
@pytest.mark.parametrize(
    ("written", "read"),
    [
        ("0\r\n", "0"),
        ("1\r\n", "1"),
        ("-1\r\n", "-1"),
        ("", "error"),
        ("ECHO is off.\r\n", "error"),
    ],
)
def test_the_native_proof_reads_only_a_whole_status(
    tmp_path: Path, written: str, read: str
) -> None:
    """tests/windows/web-page-native.ps1 runs a command as another account by a task; the task is stood in for."""
    pwsh = _find_pwsh()
    assert pwsh is not None
    (tmp_path / "runs" / "A").mkdir(parents=True)
    (tmp_path / "written").write_text(written, encoding="utf-8", newline="")
    probe = tmp_path / "probe.ps1"
    probe.write_text(
        """
param($Native, $Work)
$ErrorActionPreference = "Stop"
$Tree = [Management.Automation.Language.Parser]::ParseFile($Native, [ref]$null, [ref]$null)
$Kind = [Management.Automation.Language.FunctionDefinitionAst]
$Find = { param($Node) $Node -is $Kind -and $Node.Name -eq "Invoke-As" }
. ([scriptblock]::Create($Tree.Find($Find, $true).Extent.Text))
$Run = "r"; $Number = 0; $Names = @{ A = "a" }; $Accounts = @{ A = @{ Secret = "s" } }
function New-ScheduledTaskAction { }
function New-ScheduledTaskSettingsSet { }
function Register-ScheduledTask { }
function Start-ScheduledTask {
    $At = Join-Path $Work "runs\\A\\1"
    [IO.File]::WriteAllText("$At.out".Replace("\\", "/"), "said")
    [IO.File]::Copy("$Work/written", "$At.code".Replace("\\", "/"))
}
try { $Said = Invoke-As A Limited "x"; $Said.Code } catch { "error: $($_.Exception.Message)" }
""",
        encoding="utf-8",
    )
    native = ROOT / "tests" / "windows" / "web-page-native.ps1"
    command = [
        pwsh,
        "-NoProfile",
        "-File",
        str(probe),
        "-Native",
        str(native),
        "-Work",
        str(tmp_path),
    ]
    done = subprocess.run(command, capture_output=True, text=True, timeout=120)
    said = done.stdout.strip()
    assert done.returncode == 0, done.stdout + done.stderr
    if read == "error":
        assert said.startswith("error: how it ended cannot be read"), said + done.stderr
    else:
        assert said == read, said + done.stderr


def test_the_host_setup_is_the_last_step_of_a_node_install() -> None:
    """Trackers #4440 and #4442: a yes to the memory restarts the PC, so nothing may come after it."""
    step = INSTALL.index("$SetupExit = Invoke-NodeSetup $NodeTools")
    assert step > INSTALL.index('Say "Done. Ragon $Tag is in $InstallDir."')
    assert "Install-" not in INSTALL[step:] and "Say " not in INSTALL[step:]
    # Only the switch stands for the yes, and it belongs to a node install.
    assert INSTALL.count("[switch]$HostSetup") == 1
    assert '$HostSetup -and ($Role -ne "node" -or $UndoSsh)' in INSTALL


@pytest.fixture(scope="module")
def windows_setup_tool(tmp_path_factory: pytest.TempPathFactory) -> Path | None:
    """A real PE stand-in for the Windows setup and memory-restore invocations."""
    if os.name != "nt":
        return None
    work = tmp_path_factory.mktemp("node-setup-tool")
    program, source = work / "ragon.exe", work / "setup.cs"
    source.write_text(
        """using System;
using System.IO;

class NodeSetup {
    static int Main(string[] args) {
        if (args.Length > 1 && args[1] == "--help") {
            Console.WriteLine("usage: server run" + Environment.GetEnvironmentVariable("KNOWS"));
            return 0;
        }
        var log = Environment.GetEnvironmentVariable("RAGON_TEST_SETUP_LOG");
        File.AppendAllText(log, String.Join(" ", args) + Environment.NewLine);
        var record = Environment.GetEnvironmentVariable("RAGON_TEST_RESTORE_RECORD");
        if (String.IsNullOrEmpty(record)) return 4;
        if (Array.IndexOf(args, "--yes") >= 0) File.Delete(record);
        return 3;
    }
}
""",
        encoding="utf-8",
    )
    compiler = Path(os.environ["SYSTEMROOT"]) / "Microsoft.NET/Framework/v4.0.30319/csc.exe"
    subprocess.run(
        [str(compiler), "/nologo", f"/out:{program}", str(source)],
        cwd=work,
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    return program


@pytest.fixture
def node_setup_case(tmp_path: Path, windows_setup_tool: Path | None) -> tuple[Path, Path | None]:
    return tmp_path, windows_setup_tool


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
@pytest.mark.parametrize(
    ("record", "yes", "can_ask", "words", "said"),
    [
        ("memory.json", "$false", "$true", "server setup --restore", "The old values stay in"),
        ("memory.json", "$false", "$false", "server setup --restore --plan", "To put them back"),
        ("memory.json", "$true", "$false", "server setup --restore --yes", ""),
        ("host.json", "$true", "$true", "", "Not every setting of this PC could be put back"),
        ("", "$true", "$true", "", ""),
    ],
)
def test_an_uninstall_offers_the_old_memory_last(
    node_setup_case: tuple[Path, Path | None],
    record: str,
    yes: str,
    can_ask: str,
    words: str,
    said: str,
) -> None:
    """Tracker #4443: with the node's folder gone, the kept ragon puts the old values back."""
    tmp_path, windows_setup_tool = node_setup_case
    pwsh = _find_pwsh()
    assert pwsh is not None
    node, settings = tmp_path / "node", tmp_path / "settings"
    (node / "bin").mkdir(parents=True)
    (node / "engine").mkdir()
    settings.mkdir()
    if record:
        (settings / record).write_text("{}")
    ragon = node / "bin/ragon.exe"
    if windows_setup_tool is not None:
        shutil.copyfile(windows_setup_tool, ragon)
    else:
        ragon.write_text(
            "#!/bin/sh\n"
            'if [ "$2" = --help ]; then echo "server setup --restore [--plan]"; exit 0; fi\n'
            f'echo "$*" >> "{tmp_path}/calls"\n'
            f'case "$*" in *--yes) rm "{settings}/memory.json";; esac\nexit 3\n'
        )
        ragon.chmod(0o755)
    (node / "engine/ragon-graphics-memory.exe").write_text("graphics")
    script = tmp_path / "run.ps1"
    script.write_text(
        f"""
$Tree = [Management.Automation.Language.Parser]::ParseFile("{ROOT / "install.ps1"}", [ref]$null, [ref]$null)
$Names = "Invoke-NodeNative", "Get-NodeServerUsage", "Invoke-NodeLook", "Save-NodeWayBack", "Invoke-NodeWayBack"
$Tree.EndBlock.Statements | Where-Object {{
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $Names -contains $_.Name
}} | ForEach-Object {{ Invoke-Expression $_.Extent.Text }}
$Paths = @{{ MemoryRecord = "{settings}/memory.json"; Bin = "{node}/bin"; Engine = "{node}/engine" }}
Save-NodeWayBack $Paths
Remove-Item -Recurse -Force "{node}"
"code:$(Invoke-NodeWayBack $Paths @{{}} {yes} {can_ask})"
"""
    )
    done = subprocess.run(
        [pwsh, "-NoProfile", "-File", str(script)],
        capture_output=True,
        text=True,
        timeout=120,
        env=dict(
            os.environ,
            HOME=str(tmp_path),
            DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1",
            KNOWS=" server setup --restore [--plan]",
            RAGON_TEST_SETUP_LOG=str(tmp_path / "calls"),
            RAGON_TEST_RESTORE_RECORD=str(settings / "memory.json"),
        ),
    )
    assert f"code:{3 if words else ''}\n" in done.stdout, done.stdout + done.stderr
    calls = tmp_path / "calls"
    assert (calls.read_text().strip() if calls.exists() else "") == words
    assert said in done.stdout
    if yes == "$true" and record == "memory.json":
        assert "old values" not in done.stdout
    # Nothing is left of a PC on which nothing was changed.
    assert settings.exists() == bool(record)
    if words:
        assert (settings / "ragon-graphics-memory.exe").read_text() == "graphics"


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="pwsh test: ssh-keygen is missing")
def test_the_whole_installer_puts_the_memory_back_after_the_uninstall(tmp_path: Path) -> None:
    """The installer's own flow, with stand-ins for the release and for this PC's programs."""
    pwsh = _find_pwsh()
    assert pwsh is not None
    done = subprocess.run(
        [pwsh, "-NoProfile", "-File", str(INSTALLER_FLOW), "-UninstallOnly"],
        capture_output=True,
        text=True,
        timeout=300,
        stdin=subprocess.DEVNULL,
        env=dict(
            os.environ
            | dict.fromkeys(
                ("HOME", "TMPDIR", "TEMP", "USERPROFILE", "LOCALAPPDATA"), str(tmp_path)
            ),
            DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1",
        ),
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert "Installer uninstall checks passed." in done.stdout


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="pwsh test: ssh-keygen is missing")
def test_the_installer_fit_proof_works_without_a_userprofile(tmp_path: Path) -> None:
    pwsh = _find_pwsh()
    assert pwsh is not None
    env = dict(os.environ, HOME=str(tmp_path), TMPDIR=str(tmp_path), TEMP=str(tmp_path))
    env.pop("USERPROFILE", None)
    done = subprocess.run(
        [pwsh, "-NoProfile", "-File", str(INSTALLER_FLOW)],
        capture_output=True,
        text=True,
        timeout=120,
        stdin=subprocess.DEVNULL,
        env=env,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert "Installer fit gate checks passed." in done.stdout


def test_the_way_back_is_the_last_step_of_an_uninstall() -> None:
    start = INSTALL.index("$Gone = Uninstall-RagonNode $NodePaths")
    step = INSTALL.index("$BackExit = Invoke-NodeWayBack $NodePaths", start)
    after = INSTALL[step : INSTALL.index("return", step)]
    assert "Say " not in after and "Remove-" not in after


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_the_node_install_hands_the_host_setup_to_the_placed_ragon(
    tmp_path: Path, windows_setup_tool: Path | None
) -> None:
    """The installer's own functions, run against a ragon that records what it was asked."""
    pwsh = _find_pwsh()
    assert pwsh is not None
    ragon = tmp_path / ("ragon.exe" if windows_setup_tool else "ragon")
    if windows_setup_tool is not None:
        shutil.copyfile(windows_setup_tool, ragon)
    else:
        ragon.write_text(
            "#!/bin/sh\n"
            'if [ "$2" = --help ]; then echo "usage: server run$KNOWS"; exit 0; fi\n'
            f'echo "$*" >> "{tmp_path}/calls"\nexit 4\n'
        )
        ragon.chmod(0o755)
    script = tmp_path / "run.ps1"
    script.write_text(
        f"""
$Tree = [Management.Automation.Language.Parser]::ParseFile("{ROOT / "install.ps1"}", [ref]$null, [ref]$null)
$Names = "Invoke-NodeNative", "Get-NodeServerUsage", "Invoke-NodeLook", "Invoke-NodeSetup"
$Tree.EndBlock.Statements | Where-Object {{
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $Names -contains $_.Name
}} | ForEach-Object {{ Invoke-Expression $_.Extent.Text }}
$Tools = @{{ Ragon = "{ragon}" }}
"old:$(Invoke-NodeSetup $Tools $true $true)"
$env:KNOWS = " server memory [--plan] server setup [--plan | --yes]"
"console:$(Invoke-NodeSetup $Tools $false $true)"
"nobody:$(Invoke-NodeSetup $Tools $false $false)"
"switch:$(Invoke-NodeSetup $Tools $true $false)"
"""
    )
    done = subprocess.run(
        [pwsh, "-NoProfile", "-File", str(script)],
        capture_output=True,
        text=True,
        timeout=120,
        env=dict(
            os.environ,
            HOME=str(tmp_path),
            DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1",
            KNOWS="",
            RAGON_TEST_SETUP_LOG=str(tmp_path / "calls"),
            RAGON_TEST_RESTORE_RECORD="",
        ),
    )
    assert done.stdout.split() == ["old:", "console:4", "nobody:4", "switch:4"], done.stderr
    assert (tmp_path / "calls").read_text().splitlines() == [
        "server setup",
        "server setup --plan",
        "server setup --yes",
    ]


@pytest.mark.skipif(_find_pwsh() is None, reason="pwsh is not installed")
def test_first_pairing_receipt_names_primary_admin_command(tmp_path: Path) -> None:
    """Execute the installer's first-pairing receipt and parse the command it prints."""
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    pwsh = _find_pwsh()
    assert pwsh is not None
    script = tmp_path / "receipt.ps1"
    script.write_text(
        """
$ErrorActionPreference = 'Stop'
$Tree = [Management.Automation.Language.Parser]::ParseFile($args[0], [ref]$null, [ref]$null)
$Say = $Tree.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -eq 'Say'
}
$Receipt = $Tree.Find({
    param($Statement)
    $Statement -is [Management.Automation.Language.IfStatementAst] -and
        $Statement.Clauses[0].Item1.Extent.Text -eq '$script:NodeJobPassword' -and
        $Statement.Clauses[0].Item2.Extent.Text.Contains('Pairing: on the primary,')
}, $true)
. ([scriptblock]::Create($Say.Extent.Text))
$script:NodeJobPassword = 'fixture-only'
$NodeJobAccount = 'fixture-account'
& ([scriptblock]::Create($Receipt.Extent.Text))
""",
        encoding="utf-8",
    )
    receipt = subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(script), str(ROOT / "install.ps1")],
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    line = next(line for line in receipt.stdout.splitlines() if line.startswith("Pairing: "))
    command = line.removeprefix("Pairing: on the primary, ").removeprefix("run ").split()
    assert command[0] == "ragon-admin", line
    args = DreamferenceCLIController.build_parser().parse_args(command[1:])
    assert (args.command, args.node_command, args.name, args.user) == (
        "node",
        "add",
        "<node>",
        "fixture-account",
    )
