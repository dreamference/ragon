"""`telemetry.export.*` on a node whose services Python runs: no exporter, so no collector."""

from __future__ import annotations

import json

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.admin.telemetry_export_actions import OFF, SET, STATUS

INPUTS = {
    "collector": "https://otel.example.org:4318",
    "token": "0123456789abcdef",
    "ownCollector": True,
}


@pytest.mark.parametrize("action", [SET, OFF])
def test_a_change_is_refused_and_repeats_no_input(action: str) -> None:
    """The refusal reaches the page and the audit log, so it must not hold the token."""
    handler = AdminRunner.handler(action)
    assert handler is not None
    answer = handler(INPUTS)
    assert (answer["ok"], answer["refused"]) == (False, "platform")
    assert "0123456789abcdef" not in json.dumps(answer)
    assert "otel.example.org" not in json.dumps(answer)


def test_the_status_says_that_nothing_is_sent() -> None:
    """A read answers here too, so that a page can show why there is no collector."""
    handler = AdminRunner.handler(STATUS)
    assert handler is not None
    answer = handler({})
    assert answer["ok"] is True
    assert answer["fields"]["allowed"] is False
    assert answer["fields"]["collector"] is None
