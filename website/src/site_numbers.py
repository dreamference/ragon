"""The site's numbers live in ONE data file, ``docs/facts.json``; this checks it (owner rule R66).

Every number carries a source (``method`` says how it was measured, ``evidence`` names the file that
holds it) and a date, and belongs to a release. The site build fails on a number without a source,
without a date, or measured for a release older than the one the site names (``release.txt``).

``STALE_ALLOWED`` is a ratchet, like the code-quality ratchet: the numbers that already predate
the latest release when this rule landed. It only shrinks; a number leaves it when it is
re-measured for a newer release. A new entry is never added.
"""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any, Final

DATE: Final[re.Pattern[str]] = re.compile(r"\d{4}-\d{2}-\d{2}")
RELEASE: Final[re.Pattern[str]] = re.compile(r"(\d+)\.(\d+)\.(\d+)(?:\.\d+)?")
SOURCE_FIELDS: Final[tuple[str, ...]] = ("method", "evidence")
# Measured for 0.9.7 / 0.9.8 when 0.9.9 was the latest release (2026-12-01): re-measure, then delete.
STALE_ALLOWED: Final[frozenset[str]] = frozenset(
    {
        "speed_one_stream_ragon_serve",
        "speed_one_stream_sglang",
        "speed_one_stream_ratio",
        "swe_bench_verified_solved",
        "terminal_bench_solved",
        "rbrb_share",
    }
)


def version(text: str) -> tuple[int, int, int] | None:
    """Return a release such as ``0.9.9`` or ``v0.9.9`` as a tuple, or None when it is not one."""
    match = RELEASE.fullmatch(text.strip().removeprefix("v"))
    return None if match is None else (int(match[1]), int(match[2]), int(match[3]))


def problems(
    facts: list[dict[str, Any]],
    latest_release: str,
    allowed_stale: frozenset[str] = STALE_ALLOWED,
) -> list[str]:
    """Return one line per number that has no source, no date, or is older than the latest release."""
    latest = version(latest_release)
    found: list[str] = []
    for fact in facts:
        name = str(fact.get("id", "?"))
        for field in SOURCE_FIELDS:
            value = fact.get(field)
            if not isinstance(value, str) or not value.strip():
                found.append(f"{name}: no source ({field} is missing)")
        if not DATE.fullmatch(str(fact.get("date", ""))):
            found.append(f"{name}: no date")
        measured = version(str(fact.get("release", "")))
        if measured is None:
            found.append(f"{name}: no release")
        elif latest is not None and measured < latest and name not in allowed_stale:
            found.append(f"{name}: measured for {fact['release']}, older than {latest_release}")
    return found


def check(facts_file: Path, release_file: Path) -> list[str]:
    """Check ``docs/facts.json`` against the release the site names; return the problems."""
    facts = json.loads(facts_file.read_text(encoding="utf-8"))["facts"]
    return problems(facts, release_file.read_text(encoding="utf-8"))
