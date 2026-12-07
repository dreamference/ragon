"""The renewal, warning and expiry rules at their boundaries, from the table the Rust side reads too."""

import json
from pathlib import Path

import pytest

from dreamference.remote import remote_public_web_rules as rules

TABLE = json.loads(
    (
        Path(__file__).parent.parent
        / "ragon-rs"
        / "web"
        / "vectors"
        / "public-web-cert"
        / "rules.json"
    ).read_text()
)


@pytest.mark.parametrize("case", TABLE["cases"], ids=lambda case: case["why"])
def test_the_golden_table(case: dict) -> None:
    window = rules.CertificateWindow(case["not_before"], case["not_after"])
    assert rules.level(window, case["now"], renewal_failed=case["failed"]) == case["level"]
    assert rules.renew_due(window, case["now"]) is case["renew"]


def test_the_table_uses_the_modules_day() -> None:
    assert TABLE["day"] == rules.DAY_S


def test_notice_is_due_at_expiry_then_daily_and_not_before() -> None:
    window = rules.CertificateWindow(0, 1000)
    assert not rules.notice_due(window, 999, None)
    assert rules.notice_due(window, 1000, None)
    assert not rules.notice_due(window, 1000 + rules.DAY_S - 1, 1000)
    assert rules.notice_due(window, 1000 + rules.DAY_S, 1000)
    # A notice sent for an earlier certificate does not count for this one's expiry.
    assert rules.notice_due(window, 1000, 500)


def test_the_expired_line_comes_first_and_names_the_risk() -> None:
    window = rules.CertificateWindow(0, 1000)
    lines = rules.status_lines(window, 1000 + 3 * rules.DAY_S, "a.example.org", renewal_failed=True)
    assert lines[0].startswith("EXPIRED") and "3 days" in lines[0]
    assert rules.banner_text("ok", "a.example.org") is None
