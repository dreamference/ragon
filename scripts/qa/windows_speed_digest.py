"""Nightly Windows speed digest line: compare two consecutive three-bar reports, flag a drop over 5 %.

A report is a JSON object: ``box``, ``prompt_set``, ``date``, ``rows`` and ``bars`` with the three bars
``first_word_s`` (time to first word on long prompts, seconds, lower is better), ``writing_tps``
(steady generation, tokens/s, higher is better) and ``sessions_tps`` (several sessions at once,
total tokens/s, higher is better).

Only two reports of the same box and the same prompt set are compared. A bar that is missing,
not a positive finite number, or whose reports do not match is shown as UNMEASURED with its reason,
never as a pass. A bar worse than the previous night by MORE than 5 % is flagged; exactly 5 % is
not (exact decimals, no float rounding). Reads stored files only.
A bar outside 1e-30..1e30 is UNMEASURED (number out of range); a file
whose exponent is beyond the decimal range prints the digest with every bar UNMEASURED, a message
on stderr and exits 2. Unmatched reports are never parsed for their bars. A missing file or a stored null leaves
every bar UNMEASURED. Both the flat form above, which must carry ``rows`` (the row each scalar was read from, per bar,
equal to the selected row on both nights; a scalar report without it, such as the selector-free
output of ``decode_speed.py --digest``, is UNMEASURED), and the #313 record of scripts/decode_speed.py
(``machine_id``, ``prompts_sha256``, bars ``ttft_long_s``, ``steady_tok_s``, ``concurrent_tok_s``
as maps) are read. The nightly input is the RAW #313 arm, not ``decode_speed.py --digest`` (its
scalars drop the chosen rows): ``--prompt-tokens`` (default 32768) and ``--sessions`` (default 4)
name the one row of each map, ``all`` for writing, read on BOTH nights and shown as ``[row N]``;
a night without that row leaves the bar UNMEASURED.

Usage: ``python3 scripts/qa/windows_speed_digest.py [--check] PREVIOUS.json CURRENT.json``;
``--check`` exits 1 when any bar is flagged. Standard library only.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from decimal import Decimal
from fractions import Fraction
from pathlib import Path
from typing import Any, Final

THRESHOLD_PERCENT: Final = Fraction(5)
UNMEASURED: Final = "UNMEASURED"
FLAG: Final = "FLAG"
# bar key -> (label, unit, True when a higher number is better)
# the fourth item is the same bar's name in the #313 record (scripts/decode_speed.py)
BARS: Final = {
    "first_word_s": ("first word", "s", False, "ttft_long_s"),
    "writing_tps": ("writing", "tok/s", True, "steady_tok_s"),
    "sessions_tps": ("sessions", "tok/s", True, "concurrent_tok_s"),
}
IDENTITY: Final = (("box", "machine_id"), ("prompt_set", "prompts_sha256"))


# a bar outside these limits is not a speed: it is shown as out of range, never converted
LOW: Final = Fraction(1, 10**30)
HIGH: Final = Fraction(10**30)
OUT_OF_RANGE: Final = "out of range"
MAX_EXPONENT: Final = 400  # a decimal exponent beyond +-this is never converted


class _UnreadableError(Exception):
    """A stored report whose numbers cannot be read (an exponent beyond the decimal range)."""


def _positive(value: object) -> Fraction | str | None:
    """Exact fraction of a positive finite JSON number (a Decimal keeps its written digits).

    None when it is not one; OUT_OF_RANGE when it lies outside ``LOW``..``HIGH``.
    """
    if isinstance(value, bool) or not isinstance(value, (int, float, Decimal)):
        return None
    if isinstance(value, Decimal):
        if not value.is_finite() or value <= 0:
            return None
        if not -MAX_EXPONENT < value.adjusted() < MAX_EXPONENT:
            return OUT_OF_RANGE
        exact = Fraction(value)
    else:
        if value <= 0 or (isinstance(value, float) and not math.isfinite(value)):
            return None  # an int is never converted to float here: it may exceed float range
        exact = Fraction(value) if isinstance(value, int) else Fraction(str(value))
    return exact if LOW <= exact <= HIGH else OUT_OF_RANGE


def _identity(report: dict[str, Any], flat: str, nested: str) -> object:
    """The box or prompt-set identity from the flat keys or from the #313 record's keys."""
    return report.get(flat) or report.get(nested)


def _mismatch(previous: dict[str, Any], current: dict[str, Any]) -> str | None:
    for field, nested in IDENTITY:
        a, b = _identity(previous, field, nested), _identity(current, field, nested)
        if not a or not b:
            return f"{field} missing"
        if a != b:
            return f"{field} differs ({a} v {b})"
    return None


def _pick(previous: dict[str, Any], current: dict[str, Any], bar: str, select: dict[str, str]):
    """(old, new, row, reason): both numbers for a bar, from flat scalars or #313 bar maps.

    #313 maps (``ttft_long_s`` by prompt length, ``steady_tok_s`` as ``all``, ``concurrent_tok_s``
    by session count) are read at the ONE row ``select`` names for the bar, on both nights; a
    night lacking that row leaves the bar UNMEASURED (no fallback to another row).
    """
    key = BARS[bar][3]
    values = []
    for report in (previous, current):
        bars = report.get("bars")
        values.append(bars.get(bar, bars.get(key)) if isinstance(bars, dict) else None)
    old, new = values
    if isinstance(old, dict) or isinstance(new, dict):
        if not (isinstance(old, dict) and isinstance(new, dict)):
            return None, None, None, "bar shape differs between the reports"
        row = select[bar]
        absent = [n for n, m in (("previous", old), ("current", new)) if row not in map(str, m)]
        if absent:
            return None, None, row, f"row {row} missing in the {' and '.join(absent)} report"
        old = next(v for k, v in old.items() if str(k) == row)
        new = next(v for k, v in new.items() if str(k) == row)
        return _positive(old), _positive(new), row, None
    # a flat scalar is a number whose source row is unknown unless the report records it: the
    # ``rows`` map must name, per bar, exactly the row selected here (no map: no verdict)
    for side, report in (("previous", previous), ("current", current)):
        recorded = report.get("rows")
        got = recorded.get(bar) if isinstance(recorded, dict) else None
        if got is None:
            return None, None, None, f"no row provenance in the {side} report (flat scalar)"
        if str(got) != select[bar]:
            return None, None, None, f"{side} report is row {got}, not the selected {select[bar]}"
    return _positive(old), _positive(new), select[bar], None


def _judge(
    row: dict[str, Any],
    old: Fraction | str | None,
    new: Fraction | str | None,
    which: str | None,
    why: str | None,
    higher: bool,
) -> None:
    """Fill ``row`` with the verdict for one bar, or the reason it is UNMEASURED."""
    if why:
        row["reason"] = why
    elif OUT_OF_RANGE in (old, new):
        side = [n for n, v in (("previous", old), ("current", new)) if v == OUT_OF_RANGE]
        row["reason"] = f"number out of range in the {' and '.join(side)} report"
    elif old is None or new is None:
        gone = "both reports" if old is None and new is None else None
        gone = gone or ("the previous report" if old is None else "the current report")
        row["reason"] = f"missing or invalid in {gone}"
    else:
        worse = (old - new) if higher else (new - old)
        worse_percent = worse * 100 / old
        row.update(
            status=FLAG if worse_percent > THRESHOLD_PERCENT else "ok",
            previous=float(old),
            current=float(new),
            worse_percent=float(worse_percent),
            row=which,
        )


def compare(
    previous: object, current: object, prompt_tokens: str = "32768", sessions: str = "4"
) -> list[dict[str, Any]]:
    """One row per bar: status ok|FLAG|UNMEASURED, change_percent (worse is positive), reason.

    A report that is not an object (a missing file, a stored null) leaves every bar UNMEASURED.
    """
    unavailable = [
        name + (" (number out of range)" if isinstance(rep, _UnreadableError) else "")
        for name, rep in (("previous", previous), ("current", current))
        if not isinstance(rep, dict)
    ]
    mismatch = None
    if unavailable:
        previous, current = (r if isinstance(r, dict) else {} for r in (previous, current))
    else:
        mismatch = _mismatch(previous, current)
    select = {"first_word_s": prompt_tokens, "writing_tps": "all", "sessions_tps": sessions}
    early = (
        "report unavailable: " + " and ".join(unavailable)
        if unavailable
        else (f"unmatched: {mismatch}" if mismatch else None)
    )
    rows: list[dict[str, Any]] = []
    for key, (label, unit, higher_better, _) in BARS.items():
        row: dict[str, Any] = {"bar": key, "label": label, "unit": unit, "status": UNMEASURED}
        if early:
            row["reason"] = early
        else:
            _judge(row, *_pick(previous, current, key, select), higher_better)
        rows.append(row)
    return rows


def digest_line(
    previous: object, current: object, prompt_tokens: str = "32768", sessions: str = "4"
) -> str:
    """The one nightly line: each bar with its change, or UNMEASURED and why."""
    parts = []
    for row in compare(previous, current, prompt_tokens, sessions):
        if row["status"] == UNMEASURED:
            parts.append(f"{row['label']} UNMEASURED ({row['reason']})")
        else:
            tag = f" [row {row['row']}]" if row.get("row") else ""
            parts.append(
                f"{row['label']}{tag} {row['previous']:g} -> {row['current']:g} {row['unit']} "
                f"({-row['worse_percent']:+.1f} %) {row['status']}"
            )
    cur = current if isinstance(current, dict) else {}
    box = _identity(cur, "box", "machine_id") or "?"
    head = f"Windows speed {cur.get('date', 'unknown date')} box {box}"
    return head + ": " + "; ".join(parts)


def _load(path: Path) -> object:
    """The stored report with numbers kept exact, or None when the file is missing or not JSON."""
    try:
        return json.loads(
            path.read_text(encoding="utf-8"),
            parse_float=Decimal,
            # Let each bar's range check handle integers beyond int()'s digit limit.
            parse_int=Decimal,
            parse_constant=lambda _c: None,
        )
    except ArithmeticError:  # an exponent beyond the decimal range
        return _UnreadableError()
    except (OSError, ValueError):
        return None


def main(argv: list[str] | None = None) -> int:
    """Print the digest line; with --check return 1 when a bar is flagged."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("previous", type=Path)
    parser.add_argument("current", type=Path)
    parser.add_argument("--prompt-tokens", default="32768", help="long-prompt row of a #313 arm")
    parser.add_argument("--sessions", default="4", help="session-count row of a #313 arm")
    parser.add_argument("--check", action="store_true", help="exit 1 when a bar is flagged")
    args = parser.parse_args(argv)
    previous, current = _load(args.previous), _load(args.current)
    print(digest_line(previous, current, args.prompt_tokens, args.sessions))  # noqa: T201
    if _UnreadableError in (type(previous), type(current)):
        print("a stored report has a number out of range; nothing compared", file=sys.stderr)  # noqa: T201
        return 2
    rows = compare(previous, current, args.prompt_tokens, args.sessions)
    flagged = any(r["status"] == FLAG for r in rows)
    return 1 if (args.check and flagged) else 0


if __name__ == "__main__":
    sys.exit(main())
