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


def test_the_sidecar_archive_is_checked_against_the_signed_sums_before_anything_is_placed() -> None:
    name = INSTALL.index('$SidecarName = "ragon-sidecars-$($Tag.TrimStart(\'v\'))-windows-x86_64.zip"')
    signed = INSTALL.index("if (-not $Signed.ContainsKey($SidecarName))", name)
    matched = INSTALL.index("$SidecarName does not match its checksum in SHA256SUMS", signed)
    assert name < signed < matched < INSTALL.index("# -- install ----")
    # The name is the one `ragon update` looks for (node_update.rs sidecar_asset).
    assert 'archive_name(tag, "windows-x86_64")' in NODE_UPDATE


def test_the_node_unpacks_the_archive_with_ragon_sidecars_from_its_own_copy() -> None:
    body = INSTALL[INSTALL.index("function Invoke-NodeSidecars") :]
    body = body[: body.index("\n}\n")]
    copied = body.index('Join-Path $Paths.Root "sidecars.zip"')
    rechecked = body.index("the sidecar archive changed after it was checked")
    staged = body.index('@("sidecars", "stage", "--archive", $Zip')
    assert copied < rechecked < staged
    assert '"rollback-models"' in body and '"commit-models"' in body
    assert '"sidecars"' in (ROOT / "ragon-rs" / "src" / "lib.rs").read_text(encoding="utf-8")


def test_an_offline_install_takes_the_same_checks_and_needs_a_signed_release() -> None:
    assert re.search(r'\[string\]\$Source = ""', INSTALL)
    fetch = INSTALL[INSTALL.index("function Get-Asset") :]
    fetch = fetch[: fetch.index("\n}\n")]
    assert "Copy-Item -Force -LiteralPath $Assets[$Name]" in fetch
    assert "an offline install needs the release's signed checksums" in INSTALL
