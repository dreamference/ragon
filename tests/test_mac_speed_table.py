"""`scripts/mac_speed_table.py`: the Mac speed table and its data are generated from the bench JSON files."""

import importlib.util
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = sorted((ROOT / "tests/fixtures/mac_speed").glob("*.json"))


@pytest.fixture(scope="module")
def mod():
    spec = importlib.util.spec_from_file_location(
        "mac_speed_table", ROOT / "scripts/mac_speed_table.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_generator_reproduces_committed_draft(mod):
    """The committed pages and speed-mac.json are what the generator makes from the fixtures."""
    assert FIXTURES
    assert mod.main([str(p) for p in FIXTURES] + ["--check"]) == 0


def test_draft_cells_are_marked_and_block_release(mod):
    """Every number cell says DRAFT, greedy rows say so, and the notes keep a {{TBD marker."""
    files = [mod.load(p) for p in FIXTURES]
    block = mod.build_markdown(files)
    cells = [ln for ln in block.splitlines() if ln.startswith("| S")]
    assert cells
    assert all(ln.count("DRAFT") >= 3 for ln in cells)
    assert "greedy (temperature 0)" in block and "{{TBD" in block
    notes = (ROOT / "specs/DREAMFERENCE_MAC_NOTES_0.9.10.md").read_text(encoding="utf-8")
    assert "{{TBD" in notes


def test_final_data_has_no_draft_and_names_slower_rows(mod):
    """A final file (no draft flag, all numbers) drops DRAFT and states where Ragon is slower."""
    data = {
        "box": "b",
        "chip": "M5 Max",
        "candidate_sha": "abc",
        "splash_version": "1.7.4",
        "splash_model": "m",
        "rows": [
            {
                "row": "S3",
                "label": "read",
                "unit": "tok/s",
                "ours": 80,
                "splash_default": 100,
                "mode": "greedy",
            },
            {
                "row": "S4",
                "label": "first",
                "unit": "s",
                "ours": 1.0,
                "splash_default": 2.0,
                "mode": "greedy",
            },
        ],
    }
    block = mod.build_markdown([data])
    assert "DRAFT" not in block
    assert "slower by 20 %" in block and "faster by 100 %" in block
    assert "slower than Splash today: S3." in block


def test_speed_json_shape(mod):
    series = mod.build_speed([mod.load(p) for p in FIXTURES])["series"]
    assert [s["chip"] for s in series] == ["M5 Max", "M5 Pro"] or {s["chip"] for s in series} == {
        "M5 Max",
        "M5 Pro",
    }
    on_disk = json.loads((ROOT / "docs/speed-mac.json").read_text(encoding="utf-8"))
    assert on_disk["series"] and all(s["draft"] for s in on_disk["series"])


def test_no_preview_label_on_mac_pages():
    for rel in ("docs/nodes/mac.md", "specs/DREAMFERENCE_MAC_NOTES_0.9.10.md"):
        assert "preview" not in (ROOT / rel).read_text(encoding="utf-8").lower()
