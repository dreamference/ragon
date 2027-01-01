#!/usr/bin/env python3
"""No release without a messenger result: refuses a missing, red, old or partial live messenger run.

    messenger_release_gate.py --commit SHA [--receipt FILE]     before a release: the packaged commit
    messenger_release_gate.py --release TAG [--receipt FILE]    every morning: the published release

The live check (`scripts/messenger_live/run.py`) needs a box and test accounts that GitHub's runners
do not have. Its last run leaves `receipt.json` beside its reports: when it started, which build it
tested and each messenger's verdict, with no message text. The release reads it from the environment
variable MESSENGER_LIVE_RECEIPT (a repository variable), a box from `--receipt`. Before a release the
check runs against the candidate: `run.sh --ragon PATH --commit SHA`.

A receipt that was handed over is good until its `valid_until`, which the box moves on for as long as it
stands by the result: a box that cannot take a green back stops, and the green ends by itself.

Exit 0: a green run of that build, of every messenger, less than MAX_AGE_HOURS old. Exit 1: anything
else, one line for each reason. There is no switch that lets a release pass without it.
"""

from __future__ import annotations

import argparse
import calendar
import json
import os
import sys
import time
from pathlib import Path
from typing import Any, Final

RECEIPT_VARIABLE: Final = "MESSENGER_LIVE_RECEIPT"
MESSENGERS: Final = ("telegram", "signal")
# The check runs once a day; six hours are left for a late start and a long run.
MAX_AGE_HOURS: Final = 30
SECONDS_PER_HOUR: Final = 3600
TIME_FORMAT: Final = "%Y-%m-%dT%H:%M:%SZ"
NO_RESULT: Final = "no messenger result"
# The one verdict that counts, and the receipt's key for when the run began.
GREEN: Final = "pass"
STARTED: Final = "started"
# Until when a receipt that was handed over may be used (gate.py, hand_over()).
VALID_UNTIL: Final = "valid_until"


def read(path: Path | None) -> dict[str, Any] | None:
    """The receipt from the file, or from the environment without one; None when there is none."""
    try:
        text = path.read_text(encoding="utf-8") if path else os.environ.get(RECEIPT_VARIABLE, "")
        receipt = json.loads(text)
    except (OSError, ValueError):
        return None
    return receipt if isinstance(receipt, dict) else None


def reasons(receipt: dict[str, Any], build: tuple[str, str], now: float) -> list[str]:
    """Why this receipt does not let the build out; empty when it does.

    Args:
        receipt: The live run's receipt.
        build: The build that must have been tested: ("commit", SHA) or ("release", TAG).
        now: The time, in seconds since the epoch.
    """
    found = []
    verdicts = receipt.get("messengers", {})
    for messenger in MESSENGERS:
        verdict = verdicts.get(messenger, "missing")
        if verdict != GREEN:
            found.append(f"{messenger}: {verdict}")
    if receipt.get("exit_code") != 0:
        found.append(f"the run ended with exit {receipt.get('exit_code')}")
    key, wanted = build
    tested = receipt.get("build", {}).get(key)
    if tested != wanted:
        found.append(f"it tested another build ({key} {tested or 'not named'}, not {wanted})")
    if STARTED in receipt:
        started = calendar.timegm(time.strptime(receipt[STARTED], TIME_FORMAT))
        hours = (now - started) / SECONDS_PER_HOUR
        if not 0 <= hours <= MAX_AGE_HOURS:
            found.append(f"it is {hours:.0f} hours old (at most {MAX_AGE_HOURS})")
    else:
        found.append("it does not say when it ran")
    return found


def lapsed(receipt: dict[str, Any], now: float) -> list[str]:
    """Why a receipt that was handed over no longer counts; empty while the box stands by it."""
    if VALID_UNTIL not in receipt:
        return ["it does not say until when it is good"]
    if now < calendar.timegm(time.strptime(receipt[VALID_UNTIL], TIME_FORMAT)):
        return []
    return [f"the box has not stood by it since {receipt[VALID_UNTIL]}"]


def main() -> int:
    """Judges the receipt against the build named on the command line."""
    parser = argparse.ArgumentParser(description="No release without a messenger result.")
    parser.add_argument("--receipt", type=Path, help=f"the file; else ${RECEIPT_VARIABLE}")
    which = parser.add_mutually_exclusive_group(required=True)
    which.add_argument("--commit", help="the commit that is packaged")
    which.add_argument("--release", help="the tag of the published release")
    args = parser.parse_args()
    build = ("commit", args.commit) if args.commit else ("release", args.release)
    receipt = read(args.receipt)
    try:
        why = [NO_RESULT] if receipt is None else reasons(receipt, build, time.time())
        if receipt is not None and args.receipt is None:
            why += lapsed(receipt, time.time())
    except (AttributeError, TypeError, ValueError):
        why = [f"{NO_RESULT}: the receipt cannot be read"]
    for line in why:
        sys.stdout.write(f"❌ messengers: {line}\n")
    if not why:
        sys.stdout.write(f"✅ messengers: green for {build[0]} {build[1]}\n")
    return 1 if why else 0


if __name__ == "__main__":
    sys.exit(main())
