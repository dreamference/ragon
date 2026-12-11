"""The Signal groups notice (GR-S1, section 6.1) and the Signal docs page carry the same words."""

from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NOTICE = ROOT / "ragon-rs" / "signal" / "notice" / "group-risk.txt"
DOCS = ROOT / "docs" / "apps" / "messengers" / "signal.md"


def test_the_docs_page_carries_the_three_points_in_the_same_words():
    points = [line for line in NOTICE.read_text().splitlines() if line.strip()]
    assert len(points) == 3
    docs = DOCS.read_text()
    for point in points:
        assert point in docs


def test_the_notice_says_what_the_spec_requires():
    text = NOTICE.read_text()
    assert "sees every message of every Signal group" in text
    assert "without storing or forwarding it, but it has read it" in text
    assert '"Ragon:" prefix' in text
    assert "A mention of you is the tag" in text


def test_a_stranger_tag_is_dropped_by_a_const_gate_until_the_production_dispatch_lands():
    source = (ROOT / "ragon-rs" / "signal" / "src" / "groups.rs").read_text()
    assert 'pub const STRANGER_DISPATCH: bool = cfg!(feature = "stranger-dispatch");' in source
    serve = (ROOT / "ragon-rs" / "signal" / "src" / "serve.rs").read_text()
    assert "answers && !groups::STRANGER_DISPATCH" in serve
    assert "groups::STRANGER_DISPATCH && daemon.linked()" in serve
    manifest = (ROOT / "ragon-rs" / "signal" / "Cargo.toml").read_text()
    assert "stranger-dispatch = []" in manifest and "default =" not in manifest.split("[dependencies]")[0]
    docs = DOCS.read_text()
    assert "is ignored: it\nstarts no turn" in docs and "answers-only link" not in docs
