"""R66: the site's numbers are in one file, each with a source and a date; the build fails otherwise."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("site_numbers", ROOT / "website/src/site_numbers.py")
numbers = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(numbers)


def fact(**over):
    base = {
        "id": "x",
        "value": "1",
        "date": "2026-11-29",
        "release": "0.9.9",
        "method": "counted",
        "evidence": "README.md",
    }
    return base | over


def test_a_complete_current_number_passes():
    assert numbers.problems([fact()], "v0.9.9") == []


@pytest.mark.parametrize("field", ["method", "evidence"])
def test_a_number_without_a_source_fails(field):
    assert "no source" in numbers.problems([fact(**{field: " "})], "v0.9.9")[0]


def test_a_number_without_a_date_or_older_than_its_release_fails():
    assert "no date" in numbers.problems([fact(date="")], "v0.9.9")[0]
    assert "older than v0.10.0" in numbers.problems([fact()], "v0.10.0")[0]
    assert numbers.problems([fact(id="old")], "v0.10.0", frozenset({"old"})) == []


def test_the_real_file_passes_and_the_stale_ratchet_only_names_real_numbers():
    facts = json.loads((ROOT / "docs/facts.json").read_text(encoding="utf-8"))["facts"]
    release = (ROOT / "website/src/release.txt").read_text(encoding="utf-8")
    assert numbers.problems(facts, release) == []
    assert {f["id"] for f in facts} >= numbers.STALE_ALLOWED


def test_the_build_fails_on_a_number_without_a_source(tmp_path, monkeypatch):
    import importlib

    builder_spec = importlib.util.spec_from_file_location(
        "website_builder", ROOT / "website/src/website_builder.py"
    )
    builder = importlib.util.module_from_spec(builder_spec)
    builder_spec.loader.exec_module(builder)
    bad = tmp_path / "facts.json"
    bad.write_text(json.dumps({"facts": [fact(method="")]}), encoding="utf-8")
    monkeypatch.setattr(builder, "FACTS_FILE", bad)
    with pytest.raises(ValueError, match="need a source"):
        builder.WebsiteBuilder.check_numbers()
