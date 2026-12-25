"""The user-words spec: its links resolve and a restore warns of partial deletion records."""

import re
from pathlib import Path
from typing import Final

SPEC: Final[Path] = (
    Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_USER_WORDS.md"
)


def test_every_relative_link_of_the_user_words_spec_has_a_target() -> None:
    links = re.findall(r"\]\((\./[^)#]+)", SPEC.read_text(encoding="utf-8"))
    assert links
    assert [link for link in links if not (SPEC.parent / link).is_file()] == []


def test_a_restore_warns_whenever_later_deletions_may_be_missing() -> None:
    text = SPEC.read_text(encoding="utf-8")
    recovery = next(line for line in text.splitlines() if line.startswith("**Recovery.**"))
    assert "later deletions may be missing even when a record newer than the snapshot" in recovery
    assert "latest date the reachable records cover" in recovery
    assert "(d) Partial coverage:" in text
