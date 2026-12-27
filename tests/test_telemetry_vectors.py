"""Conformance of the O-A1 reference carrier and the typed log size projection."""

import json
import re
from pathlib import Path
from typing import Final

import pytest

from dreamference.config.log_field import LogField
from dreamference.config.log_line_formatter import LogLineFormatter
from dreamference.config.log_redactor import LogRedactor

_VECTORS: Final = (
    Path(__file__).resolve().parents[1] / "ragon-rs" / "vectors" / "logging" / "telemetry-v1.json"
)
_CASES: Final = json.loads(_VECTORS.read_text(encoding="utf-8"))
_TRACEPARENT: Final = re.compile(r"00-([0-9a-f]{32})-([0-9a-f]{16})-([0-9a-f]{2})")


def _parse_traceparent(value: str) -> list[str | int] | None:
    match = _TRACEPARENT.fullmatch(value)
    if match is None:
        return None
    trace_id, parent_id, flags = match.groups()
    if int(trace_id, 16) == 0 or int(parent_id, 16) == 0:
        return None
    return [trace_id, parent_id, int(flags, 16)]


@pytest.mark.parametrize("case", _CASES["traceparent"], ids=lambda case: case["name"])
def test_traceparent_vector(case):
    assert _parse_traceparent(case["input"]) == case["expected"]


@pytest.mark.parametrize("case", _CASES["content"], ids=lambda case: case["name"])
def test_content_vector(case):
    line = LogLineFormatter.format(
        0.0, "gate", 2, "request done", LogField.size_of(bytes=case["input"]), LogRedactor()
    )
    assert line.split(" ", 1)[1] == f"gate INFO request done bytes={case['expected_bytes']}"


def otlp_vectors() -> dict:
    """Load a fresh copy so a sender's projection cannot change another test's vector."""
    return json.loads(_VECTORS.with_name("telemetry-otlp-v1.json").read_text(encoding="utf-8"))


def content_vectors() -> list[dict]:
    """Give sender tests the same text sentinels as the log projection tests."""
    return _CASES["content"]
