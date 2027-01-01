"""Consistency checks for the usage-limit specification's published rules."""

import json
import re
from pathlib import Path

import pytest

SPEC = Path(__file__).resolve().parents[1] / "specs" / "DREAMFERENCE_USAGE_LIMITS.md"


def test_hard_stop_distinguishes_http_headers_from_websocket_frames():
    text = SPEC.read_text(encoding="utf-8")
    hard_stop = text.split("### 5.3 The hard stop\n", 1)[1].split("\n### ", 1)[0]
    assert re.search(r"^HTTP replies carry .*Retry-After.*x-should-retry", hard_stop, re.M)
    websocket = next(line for line in hard_stop.splitlines() if line.startswith("| the WebSocket"))
    frame = websocket.split("after that", 1)[1]
    assert "usage_limit_reached" in frame and "resets_at" in frame
    assert "does not repeat" in frame


@pytest.mark.xfail(strict=True, reason="bug #5102: the WebSocket frame has no status")
def test_websocket_refusal_frame_has_the_status_the_client_needs():
    """Codex maps an error frame to a used-up limit only when the frame has an error status."""
    text = SPEC.read_text(encoding="utf-8")
    hard_stop = text.split("### 5.3 The hard stop\n", 1)[1].split("\n### ", 1)[0]
    websocket = next(line for line in hard_stop.splitlines() if line.startswith("| the WebSocket"))
    quoted = websocket.split("after that", 1)[1].split("`")[1]
    frame = json.loads(quoted.replace("{…}", "{}"))
    assert frame == {"type": "error", "status": 429, "error": {}}


def test_listed_model_paths_use_the_account_policy():
    text = SPEC.read_text(encoding="utf-8")
    path_rule = next(line for line in text.splitlines() if line.startswith("- **UL-38.**"))
    assert "behind the sign-in check" not in path_rule
    assert "OP23" in path_rule and "UL-15" in path_rule
    assert "meter" in path_rule and "any other is refused" in path_rule
