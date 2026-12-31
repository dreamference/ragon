"""What the messenger pages say a person has to do before the chat answers."""

from pathlib import Path

import pytest

PAGES = Path(__file__).resolve().parents[1] / "docs" / "apps" / "messengers"


@pytest.mark.xfail(strict=True, reason="bug #1064: no pairing step for Matrix, no link to Signal groups")
def test_the_pages_name_the_matrix_pairing_and_signal_groups():
    connect = (PAGES / "matrix.md").read_text().split("## Connect over Tailscale")[1].split("\n## ")[0]
    assert "ragon pair matrix" in connect
    assert "](signal.md#signal-groups)" in (PAGES / "overview.md").read_text()
    assert "{#signal-groups}" in (PAGES / "signal.md").read_text()
