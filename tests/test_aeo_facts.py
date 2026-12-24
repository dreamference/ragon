"""Checks on `docs/facts.json`, the one data file of the facts page (specs/DREAMFERENCE_AEO.md §5.4).

Each row of plan-aeo that concerns the facts adds its test here (aeo-20 onwards).
"""

import json
import re
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
FACTS: Final[Path] = REPO / "docs" / "facts.json"
FACT_FIELDS: Final[tuple[str, ...]] = (
    "id",
    "question",
    "value",
    "unit",
    "date",
    "release",
    "method",
    "evidence",
)
DATE_PATTERN: Final[re.Pattern[str]] = re.compile(r"\d{4}-\d{2}-\d{2}")
RELEASE_PATTERN: Final[re.Pattern[str]] = re.compile(r"\d+\.\d+\.\d+")
CADENCE: Final[re.Pattern[str]] = re.compile(
    r"\b(?:daily|nightly|weekly|every (?:day|night|week))\b", re.IGNORECASE
)
# D9: context size is stated as both figures, everywhere.
CONTEXT_WORDING: Final[str] = "up to 262K; 196,608 in the default setup"
# §3: the questions Q1 to Q12 (Q12, the development share, is no longer published);
# Q2 is the definition sentence and Q9 the comparison pages.
QUESTIONS_WITH_FACTS: Final[frozenset[str]] = frozenset(
    {"Q1", "Q3", "Q6", "Q7", "Q8", "Q10", "Q11"}
)


def _facts() -> list[dict[str, str]]:
    """Return the fact entries of docs/facts.json."""
    return json.loads(FACTS.read_text(encoding="utf-8"))["facts"]


def test_facts_schema_every_entry_complete_and_its_evidence_exists():
    """Every fact has every field, a real date and release, and an evidence file holding its value."""
    facts = _facts()
    ids = [fact["id"] for fact in facts]
    assert len(ids) == len(set(ids)), "duplicate fact id"
    for fact in facts:
        assert set(fact) == set(FACT_FIELDS), fact["id"]
        for field in FACT_FIELDS:
            assert isinstance(fact[field], str), (fact["id"], field)
            assert fact[field].strip(), (fact["id"], field)
        assert DATE_PATTERN.fullmatch(fact["date"]), fact["id"]
        assert RELEASE_PATTERN.fullmatch(fact["release"]), fact["id"]
        evidence = REPO / fact["evidence"]
        assert evidence.is_file(), (fact["id"], fact["evidence"])
        assert fact["value"] in evidence.read_text(encoding="utf-8"), (
            f"{fact['id']}: value {fact['value']!r} is not in {fact['evidence']}"
        )


def test_facts_schema_covers_the_questions_and_words_context_as_d9():
    """Every question of §3 that carries a number has a fact; context entries use D9's wording."""
    facts = _facts()
    assert {fact["question"] for fact in facts} >= QUESTIONS_WITH_FACTS
    context = [fact for fact in facts if fact["question"] == "Q7"]
    assert {fact["value"] for fact in context} == {"262,144", "196,608"}
    for fact in context:
        assert CONTEXT_WORDING in fact["unit"], fact["id"]


def _unproven_cadence(fact: dict[str, str], evidence: str) -> bool:
    """Say whether the fact claims a cadence that no paragraph of its evidence gives its value."""
    claimed = CADENCE.search(f"{fact['id']} {fact['unit']} {fact['method']}".replace("_", " "))
    paragraphs = re.split(r"\n\s*\n", evidence)
    return claimed is not None and not any(
        fact["value"] in paragraph and CADENCE.search(paragraph) for paragraph in paragraphs
    )


def test_facts_cadence_is_stated_by_the_evidence():
    """A fact that says "daily" cites a paragraph that names its value and the cadence (#2241)."""
    unproven = [
        fact["id"]
        for fact in _facts()
        if _unproven_cadence(fact, (REPO / fact["evidence"]).read_text(encoding="utf-8"))
    ]
    assert unproven == []


def test_facts_cadence_guard_refuses_a_list_that_only_names_the_machine():
    """The README's machine list is no evidence of daily testing; a sentence that says so is."""
    fact = {
        "id": "machine",
        "value": "ASUS Ascent GX10",
        "unit": "machine tested daily",
        "method": "Tested on this machine.",
    }
    readme = (REPO / "README.md").read_text(encoding="utf-8")
    assert fact["value"] in readme
    assert _unproven_cadence(fact, readme)
    assert not _unproven_cadence(fact, "Ragon is tested daily on the ASUS Ascent GX10.")
