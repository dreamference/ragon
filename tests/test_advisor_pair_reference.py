"""Replay Advisor stage records from the Spark pair's HTTP proof."""

import json
from pathlib import Path
from typing import Any

import pytest

from scripts.advisor_pair_reference import compare_record

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = ROOT / "runs/603-reference.json"
RECEIPTS = ROOT / "tests/fixtures/advisor/spark_pair_http_603.jsonl"


def _replay() -> tuple[dict[str, Any], list[dict[str, Any]]]:
    fixture = json.loads(REFERENCE.read_text())
    receipts = [json.loads(line) for line in RECEIPTS.read_text().splitlines()]
    return fixture, receipts


@pytest.mark.xfail(strict=True, raises=ValueError, reason="bug #603: wrong reference IDs")
def test_spark_pair_http_records_match_the_reference() -> None:
    """Both prompts match in all three independently recorded HTTP requests."""
    fixture, receipts = _replay()
    expected = {row["id"]: row for row in fixture["rows"]}
    assert set(expected) == {"short-00", "short-01"}
    assert sorted(record["name"] for record in receipts) == [
        f"d-{prompt}-{repeat}" for prompt in sorted(expected) for repeat in range(1, 4)
    ]
    for record in receipts:
        prompt = record["name"].removeprefix("d-").rsplit("-", 1)[0]
        compare_record(record, expected[prompt], fixture["max_new"])
