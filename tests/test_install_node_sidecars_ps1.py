"""install.ps1's sidecar archive (bar W13) and offline install (-Source): what Linux can check.

The step itself runs against fakes in tests/windows/install-node.tests.ps1 and on a box in
tests/windows/sidecar-drill.ps1.
"""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.ps1").read_text(encoding="utf-8")
NODE_UPDATE = (ROOT / "ragon-rs" / "src" / "node_update.rs").read_text(encoding="utf-8")


def test_the_sidecar_archive_is_checked_against_the_signed_sums_before_anything_is_placed() -> None:
    name = INSTALL.index(
        "$SidecarName = \"ragon-sidecars-$($Tag.TrimStart('v'))-windows-x86_64.zip\""
    )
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
    assert '"rollback-models"' in body
    # The replaced models are kept here: Install-RagonNode drops them once the node is healthy.
    assert '"commit-models"' not in body
    assert '"sidecars"' in (ROOT / "ragon-rs" / "src" / "lib.rs").read_text(encoding="utf-8")


def test_an_offline_install_takes_the_same_checks_and_needs_a_signed_release() -> None:
    assert re.search(r'\[string\]\$Source = ""', INSTALL)
    fetch = INSTALL[INSTALL.index("function Get-Asset") :]
    fetch = fetch[: fetch.index("\n}\n")]
    assert "Copy-Item -Force -LiteralPath $Assets[$Name]" in fetch
    assert "an offline install needs the release's signed checksums" in INSTALL


def install_node_body() -> str:
    body = INSTALL[INSTALL.index("function Install-RagonNode") :]
    return body[: body.index("\n}\n")]


def test_the_replaced_models_are_dropped_only_after_the_engine_and_every_sidecar_are_healthy() -> (
    None
):
    body = install_node_body()
    applied = body.index("Invoke-NodeSidecars $Paths $Tools $Expect")
    service = body.index('"server", "install", "--name", $NodeServiceName')
    started = body.index('@("start", $NodeServiceName)')
    engine = body.index('@("server", "status", "--name", $NodeServiceName')
    sidecars = body.index(
        '@("sidecars", "health", "--state-dir", $Paths.NodeState, "--ragon", $Tools.Ragon, "--bin", $Paths.Bin'
    )
    commit = body.index('@("sidecars", "commit-models", "--models", $Paths.Models)')
    assert applied < service < started < engine < sidecars < commit
    assert "if ($Healthy -and $ModelsPending)" in body[sidecars - 400 : commit]


def test_a_failed_install_puts_the_replaced_models_back_before_its_clean_up() -> None:
    body = install_node_body()
    caught = body.index("} catch {", body.index("return $Healthy"))
    rollback = body.index('@("sidecars", "rollback-models", "--models", $Paths.Models)', caught)
    cleanup = body.index("Uninstall-RagonNode $Paths", caught)
    assert caught < rollback < cleanup
    assert "if ($ModelsPending)" in body[caught:rollback]


def test_a_sidecar_archive_the_signed_sums_list_must_be_there_before_anything_is_placed() -> None:
    listed = INSTALL.index(
        "if ($Signed.ContainsKey($SidecarName) -and -not $Assets.ContainsKey($SidecarName))"
    )
    refused = INSTALL.index(
        'Fail "SHA256SUMS lists $SidecarName, but $Where; nothing was installed."', listed
    )
    assert refused < INSTALL.index("# -- install ----")
    assert '"$Source does not hold it"' in INSTALL[listed:refused]


def test_the_firewall_rules_stay_with_the_supervisor() -> None:
    # Interface I1: firewall code is rel11-w-shared's; the uninstall fallback names only its two rules.
    assert "-SC-" not in INSTALL
