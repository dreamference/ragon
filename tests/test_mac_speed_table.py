"""Tests for ``scripts/mac_speed_table.py`` and the generated Apple silicon row-25 speed tables."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
from types import ModuleType
from typing import Any, Final

import pytest

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
FIXTURES: Final[Path] = ROOT / "tests/fixtures/mac_speed"


@pytest.fixture(scope="module")
def mod() -> ModuleType:
    """Load ``scripts/mac_speed_table.py`` as an importable module."""
    spec = importlib.util.spec_from_file_location(
        "mac_speed_table", ROOT / "scripts/mac_speed_table.py"
    )
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_generator_reproduces_committed_pages(mod: ModuleType) -> None:
    """Committed Markdown tables and ``docs/speed-mac.json`` match both directory and file-list inputs."""
    json_files = [str(path) for path in sorted(FIXTURES.glob("*.json"))]
    assert json_files
    assert mod.main(["--check", *json_files]) == 0
    assert mod.main([str(FIXTURES), "--check"]) == 0


def test_verdicts_match_the_json_verdicts_of_the_max_file(mod: ModuleType) -> None:
    """The 5 % ``LEVEL`` rule reproduces the verdicts recorded in the M5 Max row-25 fixture."""
    data = json.loads((FIXTURES / "m5-max-128gb.json").read_text(encoding="utf-8"))
    for r in data["rows"]:
        got = mod.verdict(r["ours"], r["splash_default"], r["unit"])
        assert got == r["verdict_default"], (r["row"], got)


def test_ship_column_is_one_constant(mod: ModuleType) -> None:
    """``OFF`` selects the OFF M5 Max fixtures while M5 Pro rows remain identical across columns."""
    on = {c["chip"]: c for c in mod.collect(FIXTURES, "ON")}
    off = {c["chip"]: c for c in mod.collect(FIXTURES, "OFF")}
    assert on["M5 Max"]["candidate_sha"] == "dfa377f5"
    assert off["M5 Max"]["candidate_sha"] == "dfa377f5"
    assert off["M5 Max"]["column"].startswith("OFF")
    assert on["M5 Pro"]["rows"] == off["M5 Pro"]["rows"]
    assert mod.SHIP_COLUMN in mod.COLUMN_SOURCES


def test_pro_rows_from_the_other_build_are_marked(mod: ModuleType) -> None:
    """Fallback ``f797cfb5`` rows on M5 Pro carry the dagger mark in the rendered table."""
    pro = next(c for c in mod.collect(FIXTURES) if c["chip"] == "M5 Pro")
    block: str = mod.chip_table(pro)
    assert pro["candidate_sha"] == "dfa377f5"
    assert "f797cfb5" in block and mod.DAGGER in block
    rows = {r["row"]: r for r in pro["rows"]}
    assert rows["S3"]["build"] == "dfa377f5" and rows["S13"]["build"] == "f797cfb5"


def test_losses_are_stated_plainly(mod: ModuleType) -> None:
    """Losses against Splash are stated without ``DRAFT``, naming no other product or work row."""
    max_chip = next(c for c in mod.collect(FIXTURES) if c["chip"] == "M5 Max")
    block: str = mod.chip_table(max_chip)
    assert (
        "**Losses against Splash default:**" in block
        and "S13 Four short streams, total write (-69 %)" in block
    )
    # Splash is the one sourced rival on this page (tests/test_public_text_other_products.py).
    assert "llama" not in block.lower()
    assert "row 25" not in block and "row 45" not in block and "SLOT" not in block
    assert "DRAFT" not in block


def test_draft_cells_are_marked(mod: ModuleType) -> None:
    """Draft fixture inputs add the ``DRAFT`` notice and prefix every rendered table cell."""
    data: dict[str, Any] = {
        "box": "m5-max-sample",
        "chip": "M5 Max",
        "candidate_sha": "abc12345",
        "splash_version": "1.7.4",
        "draft": True,
        "rows": [
            {
                "row": "S3",
                "label": "read",
                "unit": "tok/s",
                "ours": 80,
                "splash_default": 100,
                "mode": "greedy",
            }
        ],
    }
    merged = mod.merge_chip([data], [data])
    block: str = mod.build_markdown([merged])
    assert "**DRAFT.**" in block
    assert all(ln.count("DRAFT") >= 3 for ln in block.splitlines() if ln.startswith("| S3"))


def test_speed_json_shape() -> None:
    """``docs/speed-mac.json`` holds finalized M5 Max and M5 Pro series."""
    on_disk = json.loads((ROOT / "docs/speed-mac.json").read_text(encoding="utf-8"))
    assert {s["chip"] for s in on_disk["series"]} == {"M5 Max", "M5 Pro"}
    assert not any(s["draft"] for s in on_disk["series"])


def test_structured_output_and_pressure_gate_facts_are_stated() -> None:
    """The Mac node page and 0.9.10 release notes state the structured-output and pressure-gate facts."""
    mac_page = (ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8")
    notes = (ROOT / "specs/DREAMFERENCE_RELEASE_0.9.10.md").read_text(encoding="utf-8")
    assert "tructured output is off by default on the Mac" in mac_page
    assert "tructured output is off by default on the Mac" in notes
    assert "64 GB entry-tier" in mac_page and "dfa377f5" in mac_page
    assert "64 GB entry-tier" in notes and "dfa377f5" in notes
    assert "in final testing" not in mac_page.lower()


def test_owner_rulings_preserved_on_mac_page() -> None:
    """All landed owner-ruling sections remain intact on ``docs/nodes/mac.md``."""
    mac_page = (ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8")
    assert "Macs below 36 GB" in mac_page
    assert "fit.sh | sh" in mac_page
    assert "install.sh | bash -s -- --role node" in mac_page
    assert "ad hoc signed in 0.9.10, not notarised by Apple" in mac_page
    assert "## What a Mac node does not do in 0.9.10" in mac_page


def test_no_preview_label_on_mac_pages() -> None:
    """The Apple silicon Mac node page never calls the Mac node a preview."""
    assert "preview" not in (ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8").lower()


def test_the_mac_node_status_is_one_paragraph_in_the_notes() -> None:
    """The 0.9.10 notes state the Mac node's status in one paragraph, so the tag day swaps one paragraph.

    The preview paragraph names its switch and says the node is not reachable from the local
    network; no other line of the notes calls the Mac node a preview or says other computers find it.
    """
    notes = (ROOT / "specs/DREAMFERENCE_RELEASE_0.9.10.md").read_text(encoding="utf-8")
    mac = [line for line in notes.splitlines() if line.startswith("- **Apple silicon Mac node")]
    assert len(mac) == 1
    if "preview" in mac[0].lower():
        assert "RAGON_MAC_NODE_PREVIEW=1" in mac[0]
        assert "not reachable from the local network" in mac[0]
        assert "not advertised" in mac[0]
    rest = notes.replace(mac[0], "").lower()
    assert "preview" not in rest
    for claim in (
        "find this node",
        "a mac or windows node serves",
        "install with `--no-advertise`",
    ):
        assert claim not in rest
