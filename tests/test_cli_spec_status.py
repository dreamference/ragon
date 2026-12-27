"""The CLI specification lists only what `ragon-admin status` prints."""

import pathlib

SPEC = pathlib.Path(__file__).resolve().parents[1] / "specs" / "DREAMFERENCE_CLI.md"


def test_the_status_section_does_not_list_multi_step_scheduling():
    text = SPEC.read_text(encoding="utf-8")
    start = text.index("### 4.4. `ragon-admin status`")
    section = text[start : text.index("\n### ", start + 1)]
    assert "multi-step scheduling" not in section.lower()
