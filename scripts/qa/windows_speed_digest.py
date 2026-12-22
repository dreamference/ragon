"""Nightly Windows speed digest line: compare two consecutive three-bar reports, flag a drop over 5 %.

A report is a JSON object: ``box``, ``prompt_set``, ``date`` and ``bars`` with the three bars
``first_word_s`` (time to first word on long prompts, seconds, lower is better), ``writing_tps``
(steady generation, tokens/s, higher is better) and ``sessions_tps`` (several sessions at once,
total tokens/s, higher is better).

Only two reports of the same box and the same prompt set are compared. A bar that is missing,
not a positive finite number, or whose reports do not match is shown as UNMEASURED with its reason,
never as a pass. A bar worse than the previous night by MORE than 5 % is flagged; exactly 5 % is
not (exact decimal arithmetic, no float rounding). Reads stored files only.

Usage: ``python3 scripts/qa/windows_speed_digest.py [--check] PREVIOUS.json CURRENT.json``;
``--check`` exits 1 when any bar is flagged. Standard library only.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from fractions import Fraction
from pathlib import Path
from typing import Any, Final

THRESHOLD_PERCENT: Final = Fraction(5)
UNMEASURED: Final = "UNMEASURED"
FLAG: Final = "FLAG"
# bar key -> (label, unit, True when a higher number is better)
BARS: Final = {
    "first_word_s": ("first word", "s", False),
    "writing_tps": ("writing", "tok/s", True),
    "sessions_tps": ("sessions", "tok/s", True),
}


def _number(report: dict[str, Any], key: str) -> Fraction | None:
    bars = report.get("bars")
    value = bars.get(key) if isinstance(bars, dict) else None
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    if not math.isfinite(value) or value <= 0:
        return None
    return Fraction(str(value))


def _mismatch(previous: dict[str, Any], current: dict[str, Any]) -> str | None:
    for field in ("box", "prompt_set"):
        a, b = previous.get(field), current.get(field)
        if not a or not b:
            return f"{field} missing"
        if a != b:
            return f"{field} differs ({a} v {b})"
    return None


def compare(previous: dict[str, Any], current: dict[str, Any]) -> list[dict[str, Any]]:
    """One row per bar: status ok|FLAG|UNMEASURED, change_percent (worse is positive), reason."""
    mismatch = _mismatch(previous, current)
    rows: list[dict[str, Any]] = []
    for key, (label, unit, higher_better) in BARS.items():
        row: dict[str, Any] = {"bar": key, "label": label, "unit": unit, "status": UNMEASURED}
        old, new = _number(previous, key), _number(current, key)
        if mismatch:
            row["reason"] = f"unmatched: {mismatch}"
        elif old is None or new is None:
            row["reason"] = "missing or invalid in " + (
                "both reports"
                if old is None and new is None
                else "the previous report"
                if old is None
                else "the current report"
            )
        else:
            worse = (old - new) if higher_better else (new - old)
            worse_percent = worse * 100 / old
            row.update(
                status=FLAG if worse_percent > THRESHOLD_PERCENT else "ok",
                previous=float(old),
                current=float(new),
                worse_percent=float(worse_percent),
            )
        rows.append(row)
    return rows


def digest_line(previous: dict[str, Any], current: dict[str, Any]) -> str:
    """The one nightly line: each bar with its change, or UNMEASURED and why."""
    parts = []
    for row in compare(previous, current):
        if row["status"] == UNMEASURED:
            parts.append(f"{row['label']} UNMEASURED ({row['reason']})")
        else:
            parts.append(
                f"{row['label']} {row['previous']:g} -> {row['current']:g} {row['unit']} "
                f"({-row['worse_percent']:+.1f} %) {row['status']}"
            )
    head = f"Windows speed {current.get('date', 'unknown date')} box {current.get('box', '?')}"
    return head + ": " + "; ".join(parts)


def main(argv: list[str] | None = None) -> int:
    """Print the digest line; with --check return 1 when a bar is flagged."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("previous", type=Path)
    parser.add_argument("current", type=Path)
    parser.add_argument("--check", action="store_true", help="exit 1 when a bar is flagged")
    args = parser.parse_args(argv)
    previous = json.loads(args.previous.read_text(encoding="utf-8"))
    current = json.loads(args.current.read_text(encoding="utf-8"))
    print(digest_line(previous, current))  # noqa: T201
    flagged = any(r["status"] == FLAG for r in compare(previous, current))
    return 1 if (args.check and flagged) else 0


if __name__ == "__main__":
    sys.exit(main())
