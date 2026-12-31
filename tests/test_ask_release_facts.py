"""Check the evidence for every fact embedded in this release's Ask prompt."""

from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHEET = ROOT / "ragon-rs/prompts/ask-facts.tsv"


def test_ask_release_facts_match_the_release_docs():
    assert SHEET.is_file(), "Ask needs a release-pinned fact sheet"
    rows = [line.split("\t") for line in SHEET.read_text(encoding="utf-8").splitlines()]
    assert len(rows) >= 2
    assert [(scope, source) for scope, source, _ in rows[:2]] == [
        ("all", "docs/nodes/mac.md"),
        ("all", "docs/extend/documents.md"),
    ]
    assert "images are not supported on the Metal backend" in rows[0][2]
    assert "kept on your machine (Linux)" in rows[1][2]
    for scope, source, fact in rows:
        assert scope in {"all", "linux", "macos"}
        assert source in {"docs/nodes/mac.md", "docs/extend/documents.md"}
        assert fact and fact in " ".join((ROOT / source).read_text(encoding="utf-8").split()), (
            f"{source} no longer supports Ask fact: {fact}"
        )
