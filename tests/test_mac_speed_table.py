"""Tests for ``scripts/mac_speed_table.py`` and the generated Apple silicon speed tables."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
from types import ModuleType
from typing import Any, Final

import pytest

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
FIXTURES: Final[list[Path]] = sorted((ROOT / "tests/fixtures/mac_speed").glob("*.json"))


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


def test_generator_reproduces_committed_tables(mod: ModuleType) -> None:
    """Committed Markdown tables and ``docs/speed-mac.json`` match the fixtures."""
    assert FIXTURES
    assert mod.main([str(path) for path in FIXTURES] + ["--check"]) == 0


def test_prerelease_tables_carry_dated_label_and_no_draft_tokens(mod: ModuleType) -> None:
    """Pre-release fixtures label the date, mark pending cells, and omit DRAFT/{{TBD."""
    files = [mod.load(path) for path in FIXTURES]
    block: str = mod.build_markdown(files)
    assert "measured 6 december 2026; final figures come with the release" in block.lower()
    assert "in final testing" in block
    assert "greedy (temperature 0)" in block
    assert "DRAFT" not in block
    assert "{{TBD" not in block


def test_final_data_drops_prerelease_note_and_names_slower_rows(mod: ModuleType) -> None:
    """Finalized fixture data omits the pre-release caveat and reports slower rows."""
    sample: dict[str, Any] = {
        "machine": "Apple M5 Max, 128 GB unified memory",
        "chip": "M5 Max",
        "measured_date": "20 December 2026",
        "final": True,
        "splash_version": "1.7.4",
        "splash_model": "unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M",
        "rows": [
            {
                "row": "S3",
                "label": "Read a 2K-token prompt",
                "unit": "tok/s",
                "ours": 80.0,
                "splash_default": 100.0,
                "mode": "greedy",
            },
            {
                "row": "S4",
                "label": "First token after a 2K prompt",
                "unit": "s",
                "ours": 1.0,
                "splash_default": 2.0,
                "mode": "greedy",
            },
        ],
    }
    block: str = mod.build_markdown([sample])
    assert "final figures come with the release" not in block.lower()
    assert "DRAFT" not in block
    assert "slower by 20 %" in block
    assert "faster by 100 %" in block
    assert "Where Ragon is slower than Splash today: S3." in block


def test_speed_json_shape(mod: ModuleType) -> None:
    """``docs/speed-mac.json`` holds both M5 Pro and M5 Max series with dated metadata."""
    built = mod.build_speed([mod.load(path) for path in FIXTURES])
    assert {entry["chip"] for entry in built["series"]} == {"M5 Pro", "M5 Max"}
    on_disk = json.loads((ROOT / "docs/speed-mac.json").read_text(encoding="utf-8"))
    assert on_disk == built
    assert all(
        entry["note"] == "measured 6 December 2026; final figures come with the release"
        for entry in on_disk["series"]
    )


def test_no_preview_label_on_mac_page() -> None:
    """The Apple silicon Mac node page ships with full support and never calls itself a preview."""
    text = (ROOT / "docs/nodes/mac.md").read_text(encoding="utf-8").lower()
    assert "preview" not in text
