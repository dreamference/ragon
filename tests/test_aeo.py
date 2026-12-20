"""The definition sentence of D3 (specs/DREAMFERENCE_AEO.md §1.2) is held as one constant.

The README's first paragraph must be that sentence, word for word.

The docs pages of aeo-05 to aeo-12 carry the front matter `title:` and `description:`
and the h1 of §5.1, question style (D12).
"""

import json
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
README: Final[Path] = REPO / "README.md"
LISTINGS: Final[Path] = REPO / "docs" / "listings.json"

# D3: the one definition sentence, identical everywhere (site, README, docs, …).
DEFINITION: Final[str] = (
    "Ragon is an OpenAI Codex fork that runs entirely on a desk-side "
    "NVIDIA DGX Spark (or a compatible machine), with no cloud."
)

# The README names every node platform in its first sentence (sdc2-readme); the sentence above stays
# the one of the site and the docs.
README_DEFINITION: Final[str] = (
    "Ragon is a coding agent that runs entirely on your own hardware "
    "(an NVIDIA DGX Spark, an AMD Ryzen AI Max PC or an Apple silicon Mac), with no cloud."
)

# aeo-12: page, front matter title and h1, from the table of §5.1.
ROADMAP_PAGE: Final[str] = "community/roadmap.md"
ROADMAP_TITLE: Final[str] = "What is planned for Ragon?"
SWE_BENCH_HISTORY_PAGE: Final[str] = "reference/swe-bench-history.md"
SWE_BENCH_HISTORY_TITLE: Final[str] = "How have Ragon's SWE-bench results changed by release?"

# aeo-17: the record of §6.1 rule 4, one entry per submitted text; the five fields named there.
LISTING_FIELDS: Final[tuple[str, ...]] = ("place", "address", "date", "text", "state")
FIRST_ENTRY_PLACE: Final[str] = "third-party tool directory"
FIRST_ENTRY_STATE: Final[str] = "to check"


def test_readme_definition():
    """The README's first paragraph is its definition sentence, naming every node platform."""
    lines = README.read_text(encoding="utf-8").splitlines()
    # The first paragraph is the first non-blank, non-markup line.
    first_para = next(
        line.strip()
        for line in lines
        if line.strip() and not line.strip().startswith(("<", "![", "|", "#"))
    )
    assert first_para == README_DEFINITION, (
        f"README first paragraph is:\n  {first_para!r}\nexpected:\n  {README_DEFINITION!r}"
    )


def test_docs_home():
    """site_description and the docs home open with D3; title and product link."""
    mkdocs = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    assert f"site_description: {DEFINITION}" in mkdocs
    text = (REPO / "docs" / "index.md").read_text(encoding="utf-8")
    front, body = text.split("---\n", 2)[1:]
    assert "title: What is Ragon?" in front
    first_para = next(
        line.strip()
        for line in body.splitlines()
        if line.strip() and not line.strip().startswith(("<", "![", "|", "#"))
    )
    assert first_para.startswith(DEFINITION)
    assert "](https://ragon.dreamference.ai/)" in body


def test_aeo_titles_roadmap_history():
    """aeo-12: the roadmap and SWE-bench history pages carry the titles of §5.1."""
    for page, title in (
        (ROADMAP_PAGE, ROADMAP_TITLE),
        (SWE_BENCH_HISTORY_PAGE, SWE_BENCH_HISTORY_TITLE),
    ):
        text = (REPO / "docs" / page).read_text(encoding="utf-8")
        front, body = text.split("---\n", 2)[1:]
        assert f"title: {title}" in front
        assert f"description: {title}" in front
        assert f"# {title}" in body


def test_listings_schema():
    """aeo-17: docs/listings.json records every submitted text, §6.1 rule 4.

    One entry per submitted text with the five fields the rule names (place, address,
    date, text, state), and its first entry is the existing directory page found in
    the 2026-11-24 measurement, not yet checked.
    """
    entries = json.loads(LISTINGS.read_text(encoding="utf-8"))
    assert isinstance(entries, list) and entries
    for entry in entries:
        assert isinstance(entry, dict)
        for field in LISTING_FIELDS:
            assert field in entry, f"entry lacks {field!r}: {entry}"
            assert isinstance(entry[field], str)
    first = entries[0]
    assert first["place"] == FIRST_ENTRY_PLACE
    assert first["state"] == FIRST_ENTRY_STATE
