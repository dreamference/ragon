"""Summarize one Windows drafter night on one memory tier, from recorded JSON only.

Usage: python scripts/windows_drafter_result.py EXISTING CONVERTED YARDSTICK PAIRED_GATE

The three speed files use the decode_speed.py --compare arm format, plus night,
engine (including build), tier_gb, and repetitions. Each drafter arm also names its drafter
artifact and records acceptance by prompt class as {class: {accepted, proposed}}
using per-class deltas of ragon:spec_accepted_tokens_total and
ragon:spec_drafted_tokens_total for the loaded drafter. Both drafter arms record prefix_cache_bytes.
The converted arm records loaded
drafter_bytes including the sparse head.

The paired night gate supplies machine_id, night, tier_gb, engine, model, weights, precision, existing_drafter,
converted_drafter, check, passed and the four disjoint task counts both, neither,
baseline_only, candidate_only. Its check identifies the archived quality result.
It decides quality. The speed arms retain their separate shared quality check.
Exit 0 for a steady-writing gain within budget, 1 for failed qualification, 2 for
invalid evidence. Read against_existing for first-word and concurrent performance.
Headline eligibility also requires parity on every yardstick row.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from decode_speed import (
    BAR_STEADY,
    PUBLISH_MIN_RUNS,
    _bar_map,
    _load_record,
    _shown,
    _text,
    compare_bars,
)

BUDGET_BYTES = {64: 6_000_000_000, 128: 16_000_000_000}
PAIR_COUNTS = ("both", "neither", "baseline_only", "candidate_only")


def read_object(path: Path) -> dict[str, Any]:
    """Load a recorded arm or gate without rounding bar values."""
    record = _load_record(str(path))
    if not isinstance(record, dict):
        raise ValueError(f"{path.name} must be a JSON object")
    return record


def count(record: dict[str, Any], key: str, minimum: int = 0) -> int:
    """Read an integral counter and reject booleans and out-of-range values."""
    value = record.get(key)
    if type(value) is not int or value < minimum:
        raise ValueError(f"{key} must be an integer >= {minimum}")
    return value


def match(first: dict, second: dict, fields: tuple[str, ...]) -> None:
    """Require matching, nonblank identifiers across two records."""
    for key in fields:
        if _text(first, key) != _text(second, key):
            raise ValueError(f"unmatched {key}")


def acceptance(arm: dict) -> dict:
    """Keep each class's raw token counts alongside its acceptance rate."""
    by_class = arm.get("acceptance")
    if not isinstance(by_class, dict) or not by_class:
        raise ValueError("missing per-class acceptance")
    result = {}
    for name, row in by_class.items():
        if not name.strip() or not isinstance(row, dict):
            raise ValueError("invalid prompt class")
        accepted, proposed = count(row, "accepted"), count(row, "proposed", 1)
        if accepted > proposed:
            raise ValueError(f"{name}: accepted exceeds proposed")
        result[name] = {"accepted": accepted, "proposed": proposed, "rate": accepted / proposed}
    return result


def night_result(existing: dict, converted: dict, yardstick_path: Path, gate: dict) -> dict:
    """Bind the paired quality result to its drafter arms before judging speed."""
    match(
        existing,
        converted,
        ("night", "engine", "machine_id", "prompts_sha256", "model", "weights", "precision"),
    )
    match(gate, converted, ("night", "engine", "machine_id", "model", "weights", "precision"))
    tier = count(converted, "tier_gb")
    if tier not in BUDGET_BYTES or any(count(arm, "tier_gb") != tier for arm in (existing, gate)):
        raise ValueError("unmatched or unsupported tier_gb")
    old, new = _text(existing, "drafter"), _text(converted, "drafter")
    if old == new or (old, new) != (
        _text(gate, "existing_drafter"),
        _text(gate, "converted_drafter"),
    ):
        raise ValueError("unmatched drafter pair")
    quality = {key: count(gate, key) for key in PAIR_COUNTS}
    if not sum(quality.values()) or type(gate.get("passed")) is not bool:
        raise ValueError("missing paired quality verdict or empty night")
    quality.update(check=_text(gate, "check"), passed=gate["passed"])
    result = {
        key: converted[key]
        for key in (
            "night",
            "engine",
            "machine_id",
            "prompts_sha256",
            "model",
            "weights",
            "precision",
            "tier_gb",
        )
    }
    result.update(
        existing_drafter=old,
        converted_drafter=new,
        paired_quality=quality,
        qualified=False,
        headline_eligible=False,
    )
    if not quality["passed"]:
        return result

    result.update(speed_result(existing, converted, read_object(yardstick_path), tier))
    return result


def speed_result(existing: dict, converted: dict, yardstick: dict, tier: int) -> dict:
    """Compare both references under matched conditions on the measured tier."""
    match(converted, yardstick, ("night",))
    if count(yardstick, "tier_gb") != tier or _text(yardstick, "engine") == converted["engine"]:
        raise ValueError("yardstick must be another engine on the measured tier")
    repetitions = count(converted, "repetitions", PUBLISH_MIN_RUNS)
    if any(count(arm, "repetitions") != repetitions for arm in (existing, yardstick)):
        raise ValueError("unmatched repetitions")
    improvement = compare_bars(converted, existing)
    parity = compare_bars(converted, yardstick)
    rates = {
        name: acceptance(arm) for name, arm in (("existing", existing), ("converted", converted))
    }
    if rates["existing"].keys() != rates["converted"].keys():
        raise ValueError("unmatched acceptance classes")
    drafter = count(converted, "drafter_bytes", 1)
    cache = count(converted, "prefix_cache_bytes")
    if count(existing, "prefix_cache_bytes") != cache:
        raise ValueError("unmatched prefix_cache_bytes across drafter arms")
    total = drafter + cache
    budget = BUDGET_BYTES[tier]
    before = _bar_map(existing, BAR_STEADY)["all"]
    after = _bar_map(converted, BAR_STEADY)["all"]
    qualified = after > before and total <= budget
    return {
        "repetitions": repetitions,
        "shared_quality_check": converted["quality"]["check"],
        "acceptance": rates,
        "memory": {
            "drafter_bytes": drafter,
            "prefix_cache_bytes": cache,
            "total_bytes": total,
            "budget_bytes": budget,
            "within_budget": total <= budget,
        },
        "steady_gain_percent": _shown(100 * (after - before) / before) if after != before else 0,
        "against_existing": improvement,
        "yardstick_engine": yardstick["engine"],
        "against_yardstick": parity,
        "qualified": qualified,
        "headline_eligible": qualified and parity["all_met"],
    }


def main() -> int:
    """Write one JSON result, or explain which input cannot be compared."""
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("existing", "converted", "yardstick", "paired_gate"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    try:
        result = night_result(
            read_object(args.existing),
            read_object(args.converted),
            args.yardstick,
            read_object(args.paired_gate),
        )
        print(json.dumps(result, indent=2, allow_nan=False))  # noqa: T201
    except (ValueError, OSError, ArithmeticError, RecursionError) as error:
        print(f"refused: {error}", file=sys.stderr)  # noqa: T201
        return 2
    return 0 if result["qualified"] else 1


if __name__ == "__main__":
    sys.exit(main())
