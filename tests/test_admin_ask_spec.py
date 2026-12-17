"""Section 18 of the Admin UI spec: the Ask box acts over the official Admin REST API."""

from pathlib import Path

SPEC = Path(__file__).resolve().parents[1] / "specs" / "DREAMFERENCE_RAGON_ADMIN_UI.md"


def _section_18() -> str:
    text = SPEC.read_text(encoding="utf-8")
    return text[text.index("## 18. Ask Ragon in Admin") :]


def _paragraph(start: str) -> str:
    body = _section_18()
    i = body.index(start)
    return body[i : body.index("\n\n", i)]


def test_box_actions_run_under_the_administrator_session_not_a_key():
    para = _paragraph("Only the confirmed UI control sends")
    assert "never under an API key" in para
    assert "Admin-Step-Up" in para and "Admin-Review" in para and "Idempotency-Key" in para
    assert "confirm: {action, nodeId, target}" in para
    assert "for third-party machine clients only" in para
    assert "audit record names the administrator" in para
    assert "audited with the key's name" not in para


def test_box_uses_only_the_assistant_endpoints_and_has_no_mutation_route():
    para = _paragraph("Only the confirmed UI control sends")
    for route in (
        "/api/admin/v1/assistant/reference",
        "/api/admin/v1/assistant/answers",
        "/api/admin/v1/assistant/reviews",
    ):
        assert route in para
    assert "no mutation route of its own" in para
    assert "no route of its own" not in para.replace("no mutation route of its own", "")
    assert "/api/admin/run" not in _section_18()
