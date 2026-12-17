"""install.ps1 -Role node: what Linux can check about it without running PowerShell.

The logic itself runs in tests/windows/install-node.tests.ps1 (temp prefix, fake sc.exe, icacls
and ragon), which windows.yml runs under Windows PowerShell 5.1. The installer fit entry-point
tests exercise elevation and uninstall ordering. Here: the script stays ASCII,
the node's checks come before anything is placed, the state table matches the Rust one, and the
record install.ps1 writes is the one `ragon update` (ragon-rs/src/node_update.rs) reads.
"""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.ps1").read_text(encoding="utf-8")
NODE_UPDATE = (ROOT / "ragon-rs" / "src" / "node_update.rs").read_text(encoding="utf-8")
LOCATOR = ROOT / "ragon-rs" / "node-locator" / "src" / "lib.rs"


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


def test_the_windows_node_is_refused_before_anything_is_fetched_until_0_9_10_1() -> None:
    gate = INSTALL.index(
        'if ($Role -eq "node" -and -not $Uninstall -and $env:RAGON_WINDOWS_NODE_EARLY'
    )
    refusal = INSTALL.index("the Windows node comes in Ragon 0.9.10.1", gate)
    assert INSTALL[gate:refusal].count("\n") == 1 and "Fail " in INSTALL[gate:refusal]
    assert "Nothing was installed." in INSTALL[refusal : INSTALL.index("\n", refusal)]
    for later in ("# -- which machine", "$Work = Join-Path", "Invoke-RestMethod -Uri $ReleaseUrl"):
        assert gate < INSTALL.index(later)


def test_the_windows_node_override_is_named_for_developers_only() -> None:
    header = INSTALL[: INSTALL.index("#>")]
    assert "0.9.10.1" in header and "RAGON_WINDOWS_NODE_EARLY" not in header
    dev = (ROOT / "docs" / "dev" / "install-modes.md").read_text(encoding="utf-8")
    assert "RAGON_WINDOWS_NODE_EARLY=1" in dev
    user_docs = [
        path
        for path in (ROOT / "docs").rglob("*.md")
        if "dev" not in path.relative_to(ROOT / "docs").parts
        and "RAGON_WINDOWS_NODE_EARLY" in path.read_text(encoding="utf-8")
    ]
    assert user_docs == []


def test_the_entry_point_tests_cover_the_refusal_and_the_uninstall() -> None:
    tests = (ROOT / "tests" / "windows" / "install-fit.tests.ps1").read_text(encoding="utf-8")
    refused = tests.index('$env:RAGON_WINDOWS_NODE_EARLY = ""')
    assert (
        tests.index('"the Windows node comes in Ragon 0.9.10.1', refused)
        < tests.index('@("uninstall") -FromFile -Uninstall', refused)
        < tests.index('$env:RAGON_WINDOWS_NODE_EARLY = "1"', refused)
    )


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
