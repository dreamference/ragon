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


def test_a_stranger_tag_is_an_answers_only_turn_not_a_disabled_flag():
    source = (ROOT / "ragon-rs" / "signal" / "src" / "groups.rs").read_text()
    assert "ANSWERS_ONLY_PROFILE" not in source
    assert "NoAnswersOnlyProfile" not in source
    assert "Role::AnswersOnly" in source
    docs = DOCS.read_text()
    assert "answers-only link" in docs and "Until the\nanswers-only profile exists" not in docs
