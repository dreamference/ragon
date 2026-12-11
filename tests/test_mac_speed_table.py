"""`scripts/mac_speed_table.py`: the Mac speed table and its data are generated from the bench JSON files."""

import importlib.util
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "tests/fixtures/mac_speed"


@pytest.fixture(scope="module")
def mod():
    spec = importlib.util.spec_from_file_location(
        "mac_speed_table", ROOT / "scripts/mac_speed_table.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_generator_reproduces_committed_pages(mod):
    """The committed pages and speed-mac.json are what the generator makes from the fixture files."""
    assert mod.main([str(FIXTURES), "--check"]) == 0


def test_verdicts_match_the_json_verdicts_of_the_max_file(mod):
    """The rule (LEVEL within 5 %) reproduces the verdicts the benchmark job wrote for the M5 Max."""
    data = json.loads((FIXTURES / "puffin-studio-1.json").read_text(encoding="utf-8"))
    for r in data["rows"]:
        got = mod.verdict(r["ours"], r["splash_default"], r["unit"])
        assert got == r["verdict_default"], (r["row"], got)


def test_ship_column_is_one_constant(mod):
    """OFF picks other files for the M5 Max, and the M5 Pro files are the same in both columns."""
    on = {c["chip"]: c for c in mod.collect(FIXTURES, "ON")}
    off = {c["chip"]: c for c in mod.collect(FIXTURES, "OFF")}
    assert on["M5 Max"]["candidate_sha"] == "dfa377f5"
    assert off["M5 Max"]["candidate_sha"] == "dfa377f5"
    assert off["M5 Max"]["column"].startswith("OFF")
    assert on["M5 Pro"]["rows"] == off["M5 Pro"]["rows"]
    assert mod.SHIP_COLUMN in mod.COLUMN_SOURCES


def test_pro_rows_from_the_other_build_are_marked(mod):
    pro = next(c for c in mod.collect(FIXTURES) if c["chip"] == "M5 Pro")
    block = mod.chip_table(pro)
    assert pro["candidate_sha"] == "dfa377f5"
    assert "f797cfb5" in block and mod.DAGGER in block
    rows = {r["row"]: r for r in pro["rows"]}
    assert rows["S3"]["build"] == "dfa377f5" and rows["S13"]["build"] == "f797cfb5"


def test_losses_are_stated_plainly(mod):
    max_chip = next(c for c in mod.collect(FIXTURES) if c["chip"] == "M5 Max")
    block = mod.chip_table(max_chip)
    assert (
        "**Losses against Splash default:**" in block
        and "S13 Four short streams, total write (-69 %)" in block
    )
    assert "faster on every speed row" in block and "model load" in block
    assert "DRAFT" not in block


def test_draft_cells_are_marked(mod):
    data = {
        "box": "b",
        "chip": "M5 Max",
        "candidate_sha": "abc",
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
    block = mod.build_markdown([merged])
    assert "{{TBD" in block
    assert all(ln.count("DRAFT") >= 3 for ln in block.splitlines() if ln.startswith("| S3"))


def test_speed_json_shape(mod):
    on_disk = json.loads((ROOT / "docs/speed-mac.json").read_text(encoding="utf-8"))
    assert {s["chip"] for s in on_disk["series"]} == {"M5 Max", "M5 Pro"}
    assert not any(s["draft"] for s in on_disk["series"])


def test_structured_output_default_is_stated():
    for rel in (
        "docs/nodes/mac.md",
        "docs/reference/benchmarks.md",
        "specs/DREAMFERENCE_MAC_NOTES_0.9.10.md",
    ):
        assert "tructured output is off by default on the Mac" in (ROOT / rel).read_text(
            encoding="utf-8"
        )


def test_no_preview_label_on_mac_pages():
    for rel in ("docs/nodes/mac.md", "specs/DREAMFERENCE_MAC_NOTES_0.9.10.md"):
        assert "preview" not in (ROOT / rel).read_text(encoding="utf-8").lower()
