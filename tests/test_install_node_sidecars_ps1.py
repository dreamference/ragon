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


def test_the_uninstall_fallback_also_removes_the_sidecars_firewall_rules() -> None:
    body = INSTALL[INSTALL.index("function Uninstall-RagonNode") :]
    body = body[: body.index("\n}\n")]
    assert '"Ragon-Node-$NodeServiceName-SC-*"' in body
    assert "were kept; -RemoveData removes them too" in INSTALL
