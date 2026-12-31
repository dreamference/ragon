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
    fixture = json.loads(REFERENCE.read_text(encoding="utf-8"))
    receipts = [json.loads(line) for line in RECEIPTS.read_text(encoding="utf-8").splitlines()]
    return fixture, receipts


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


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("ids", [0]),
        ("digests", []),
        ("digests", ["0" * 16]),
        ("end", "max_new"),
        ("max_new", 1),
        ("n_prompt", 1),
        ("prompt_sha256", "0" * 64),
    ],
)
def test_a_changed_stage_record_fails(field: str, value: object) -> None:
    """Any changed or missing evidence makes the exact comparison fail."""
    fixture, receipts = _replay()
    record = receipts[0] | {field: value}
    with pytest.raises(ValueError, match=rf"^{field} differs from the reference$"):
        compare_record(record, fixture["rows"][0], fixture["max_new"])


def test_missing_step_digests_fail() -> None:
    """A record without step digests cannot pass on output IDs alone."""
    fixture, receipts = _replay()
    record = receipts[0]
    del record["digests"]
    with pytest.raises(ValueError, match=r"^digests differs from the reference$"):
        compare_record(record, fixture["rows"][0], fixture["max_new"])
