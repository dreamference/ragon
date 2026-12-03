"""scripts/fit/fit.ps1, the fit check for Windows: read as text, the fixtures as data.

specs/DREAMFERENCE_FIT_CARD.md sections 3.3, 6.1, 6.2 and 9 (rows "fit.ps1", "No network" and "No
identifiers"). No PowerShell runs here: the script is read as text, as tests/test_install_ps1.py
reads install.ps1, and the `fit-check` job of windows.yml runs it under Windows PowerShell 5.1
against tests/fixtures/fit-win with scripts/fit/check_fixtures.ps1. The fixtures' expected answers
are checked here against the same rule in Python, so a wrong expectation fails on Linux first.
"""

import json
import math
import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
FIT_PS1 = ROOT / "scripts" / "fit" / "fit.ps1"
CHECK_PS1 = ROOT / "scripts" / "fit" / "check_fixtures.ps1"
WINDOWS_YML = ROOT / ".github" / "workflows" / "windows.yml"
FIXTURES = ROOT / "tests" / "fixtures" / "fit-win"
CASES = sorted(p.name for p in FIXTURES.iterdir() if p.is_dir())
GIB = 1 << 30


def code_of(text: str) -> str:
    """The script without its comment lines and the help block, so a comment can name a banned thing."""
    text = re.sub(r"<#.*?#>", "", text, flags=re.S)
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def fixture(case: str, name: str):
    return json.loads((FIXTURES / case / f"{name}.json").read_text(encoding="utf-8"))


def table() -> dict:
    text = FIT_PS1.read_text(encoding="utf-8")
    m = re.search(
        r"# ---- fit-table begin ----\n\$FitTableJson = @'\n(.*?)\n'@\n# ---- fit-table end ----",
        text,
        re.S,
    )
    assert m, "the table sits between its two marker lines"
    return json.loads(m.group(1))


def nominal_gb(rules: dict, size_bytes: float) -> int:
    gb = size_bytes / GIB
    sizes = rules["nominal_sizes_gb"]
    at = next((i for i, s in enumerate(sizes) if s >= gb), None)
    if at is None:
        return sizes[-1]
    if gb < sizes[at] * rules["below_fraction"]:
        return sizes[at - 1] if at else math.floor(gb)
    return sizes[at]


def test_the_script_makes_no_network_request():
    code = code_of(FIT_PS1.read_text(encoding="utf-8"))
    for banned in (
        "Invoke-WebRequest",
        "Invoke-RestMethod",
        "Net.WebClient",
        "WebClient",
        "Start-BitsTransfer",
        "TcpClient",
        "Net.Sockets",
        "HttpClient",
        "iwr ",
        "irm ",
    ):
        # The one `irm` is the install command the answer prints for the user to run, inside a string.
        if banned == "irm ":
            assert all(line.count('"') >= 2 for line in code.splitlines() if "irm " in line)
            continue
        assert banned not in code, banned


def test_memory_is_the_sum_of_the_modules_and_total_physical_memory_is_not_used():
    code = code_of(FIT_PS1.read_text(encoding="utf-8"))
    assert "Win32_PhysicalMemory" in code
    assert re.search(r"\$sum \+= \[double\]\$module\.Capacity", code)
    assert "TotalPhysicalMemory" not in code
    assert "Win32_ComputerSystem" not in code


def test_no_identifier_is_read():
    code = code_of(FIT_PS1.read_text(encoding="utf-8"))
    for banned in (
        "Win32_BIOS",
        "Win32_NetworkAdapter",
        "Get-NetAdapter",
        "Get-NetIPAddress",
        "COMPUTERNAME",
        "USERNAME",
        "USERDOMAIN",
        "Get-LocalUser",
        "WindowsIdentity",
        "MachineName",
        "GetHostName",
        "SerialNumber",
        "MACAddress",
    ):
        assert banned not in code, banned


def test_every_cim_query_has_a_five_second_timeout_and_a_fixture_seam():
    code = code_of(FIT_PS1.read_text(encoding="utf-8"))
    queries = re.findall(r"Get-CimInstance[^\n]*", code)
    assert len(queries) == 4
    assert all("-OperationTimeoutSec 5" in q for q in queries)
    assert code.count("$env:RAGON_FIT_FIXTURES") >= 5


def test_the_script_asks_for_no_administrator_and_no_module():
    code = FIT_PS1.read_text(encoding="utf-8")
    assert "RunAsAdministrator" not in code
    assert "Import-Module" not in code
    assert "Install-Module" not in code
    assert "#Requires" not in code


def test_the_embedded_table_has_the_schema_and_the_rules_of_the_spec():
    t = table()
    assert t["schema"] == 1
    assert t["rules"]["nominal_sizes_gb"] == [16, 24, 32, 36, 48, 64, 96, 128, 192, 256]
    assert t["rules"]["below_fraction"] == 0.85
    assert [(x["min_gb"], x["tier"]) for x in t["rules"]["tiers"]] == [
        (128, "full"),
        (64, "entry"),
        (0, "client"),
    ]
    assert {f["id"] for f in t["families"]} >= {"amd-gfx1151", "nvidia-gb10"}


@pytest.mark.parametrize(
    ("gib", "expected"),
    [
        (128, 128),
        (119, 128),
        (96, 96),
        (110, 128),
        (100, 96),
        (32, 32),
        (64, 64),
        (62, 64),
        (16, 16),
        (7.6, 7),
        (300, 256),
    ],
)
def test_the_rounding_rule(gib, expected):
    assert nominal_gb(table()["rules"], gib * GIB) == expected


def test_the_carve_out_machine_reports_32_but_its_modules_sum_to_128():
    assert fixture("amd395-128-carveout96", "totalphysical")["TotalPhysicalMemory"] == 32 * GIB
    assert sum(m["Capacity"] for m in fixture("amd395-128-carveout96", "memory")) == 128 * GIB


@pytest.mark.parametrize("case", CASES)
def test_each_fixture_expects_what_the_rule_gives(case):
    t = table()
    expected = fixture(case, "expected")
    mem = nominal_gb(t["rules"], sum(m["Capacity"] for m in fixture(case, "memory")))
    assert expected["facts"]["memory_gb"] == mem
    chip = fixture(case, "cpu")["Name"]
    family = None
    for f in t["families"]:
        m = f["match"]
        if (
            m.get("os", "windows") == "windows"
            and "cpu_brand_re" in m
            and re.search(m["cpu_brand_re"], chip, re.I)
        ):
            family = f
            break
    if family is None or not family["engine"]:
        tier = "client"
    else:
        tier = next(x["tier"] for x in t["rules"]["tiers"] if mem >= x["min_gb"])
    assert expected["tier"] == tier
    assert expected["reason_key"] == (
        "fc.reason." + tier if tier != "client" else "fc.reason.client_chip"
    )
    assert expected["facts"]["disk_free_gb"] == fixture(case, "disk")["FreeBytes"] // GIB
    if tier != "client":
        row = next(
            r
            for r in t["rows"]
            if r["family"] == family["id"] and r["memory_gb"] == mem and "windows" in r["os"]
        )
        for key, cell in expected["expect"].items():
            assert cell == {"value": row[key]["value"], "kind": row[key]["kind"]}
    else:
        assert expected["expect"] == {}


def test_the_fixtures_cover_the_four_machines_and_plant_identifiers():
    assert CASES == ["amd395-128-carveout96", "amd395-64", "arm-laptop-16", "nvidia-pc-32"]
    for case in CASES:
        # Win32_BIOS is never queried; the fixture still carries a serial the script must not print.
        assert fixture(case, "bios")["SerialNumber"]
        assert fixture(case, "computer")["Name"]
        assert fixture(case, "user")["Name"]
        assert fixture(case, "nic")["MACAddress"]
        assert fixture(case, "nic")["IPAddress"]


def test_the_script_never_reads_the_planted_files():
    code = code_of(FIT_PS1.read_text(encoding="utf-8"))
    for name in ("computer", "user", "bios", "nic", "totalphysical"):
        assert f'"{name}"' not in code


def test_windows_yml_runs_the_fixtures_under_powershell_5_1_and_never_the_real_probe():
    text = WINDOWS_YML.read_text(encoding="utf-8")
    job = text[text.index("  fit-check:") :]
    assert "shell: powershell" in job  # Windows PowerShell 5.1, not pwsh
    assert "check_fixtures.ps1" in job
    assert not re.search(r"fit[\\/]fit\.ps1", job)  # the real probe is never run directly
    check = CHECK_PS1.read_text(encoding="utf-8")
    assert "powershell.exe" in check
    assert "RAGON_FIT_FIXTURES = $Case" in check
    assert "expected.json" in check


def test_the_script_is_ascii_so_no_encoding_can_mangle_it():
    # Windows PowerShell 5.1 reads a file without a byte-order mark as Windows-1252, and `irm | iex`
    # decodes a download by its charset header; the middle dot of the answer is built from its code point.
    for path in (FIT_PS1, CHECK_PS1):
        path.read_text(encoding="utf-8").encode("ascii")
