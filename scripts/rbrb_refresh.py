"""Refresh the RBRB public data with the running week so far, in the RBRB data checkout.

python scripts/rbrb_refresh.py            # export the running week, ingest it provisionally, regenerate, stage
python scripts/rbrb_refresh.py --commit   # the same, then commit the data checkout's four files as the docs team bot

The data checkout is a clone of dreamference/rbrb (--data-dir; default $RBRB_DATA_DIR, else ~/.cache/rbrb-data): the
public data lives there, not in the main tree (owner, 2026-12-19). This repository is only read: the week's commits
are counted on its origin/main.

A past week that still stands as provisional is closed first: the gate's frozen figure for it replaces the
point, so no finished week is shown "so far".

Does nothing when `rbrb-gate` is not on PATH. Only the aggregate week numbers of the export are read (the ledger
stays private). It never pushes itself. The as_team.py flush runs this script once a day (its first flush from 21:00
UTC) from a throwaway worktree of a fresh origin/main, on a data checkout reset to the RBRB repository's main, and
pushes the resulting commit there; a refused push is retried by the next flush.
"""

import argparse
import datetime
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import rbrb

ROOT = rbrb.ROOT
PATHS = ("docs/rbrb.json", "images/rbrb.svg", "images/rbrb-badge.svg", "README.md")
TEAM = "docs"
# The commits are counted on the published history, not on the checkout's HEAD.
COUNTS_REF = "origin/main"


def running_week(today: datetime.date) -> str:
    """The ISO week of `today`, e.g. "2026-W47"."""
    year, num, _ = today.isocalendar()
    return f"{year}-W{num:02d}"


def _git(data: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(data), *args], capture_output=True, text=True, check=True
    ).stdout


def _ours(path: str) -> bool:
    return path in PATHS


def _ingest_week(gate: str, week: str, data: Path, final: bool) -> bool:
    """Export one week and ingest it into the data checkout; False (with a message) when either step fails."""
    with tempfile.TemporaryDirectory() as folder:
        export = Path(folder) / "export.json"
        subprocess.run(
            [gate, "--export", str(export), "--week", week], capture_output=True, text=True
        )
        # rbrb-gate exits 1 when the week is below target; that is a verdict, not an export failure.
        if not export.exists():
            print(f"rbrb-gate could not export {week}", file=sys.stderr)
            return False
        flags = [] if final else ["--provisional"]
        where = ["--data-dir", str(data), "--ref", COUNTS_REF]
        return rbrb.main(["--ingest", str(export), *flags, *where]) == 0


def refresh(commit: bool, today: datetime.date | None = None, data: Path | None = None) -> int:
    """Export the running week, ingest it provisionally into the data checkout and stage; optionally commit.

    Args:
        commit: Commit the staged files as the docs team bot.
        today: The current UTC date (default: today).
        data: The RBRB data checkout (default: `rbrb.data_dir()`).

    Returns:
        An exit code.
    """
    data = data or rbrb.data_dir()
    gate = shutil.which("rbrb-gate")
    if gate is None:
        print("rbrb-gate is not on PATH: nothing to refresh")
        return 0
    week = running_week(today or datetime.datetime.now(datetime.timezone.utc).date())
    source = data / rbrb.DATA_REL
    if not source.is_file():
        print("the RBRB data checkout has no docs/rbrb.json: nothing written", file=sys.stderr)
        return 1
    points = json.loads(source.read_text(encoding="utf-8"))["points"]
    for past in [p["week"] for p in points if p.get("provisional") and p["week"] < week]:
        # A failure leaves that week provisional for the next run; the running week is still refreshed.
        _ingest_week(gate, past, data, final=True)
    if not _ingest_week(gate, week, data, final=False):
        return 1
    _git(data, "add", "--", *[path for path in PATHS if (data / path).exists()])
    if not commit:
        return 0
    staged = _git(data, "diff", "--cached", "--name-only").split()
    if not staged:
        print(f"RBRB {week}: unchanged")
        return 0
    if not all(_ours(path) for path in staged):
        print("refusing to commit: other files are staged", file=sys.stderr)
        return 1
    script = ROOT / "scripts" / "as_team.py"
    subprocess.run(
        [
            sys.executable,
            str(script),
            "commit",
            TEAM,
            "-m",
            f"docs: RBRB {week} so far",
            "--ragon-tokens",
            "0",
        ],
        cwd=data,
        check=True,
    )
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--commit", action="store_true", help="commit the staged files as the docs team bot"
    )
    parser.add_argument("--data-dir", metavar="DIR", help="the RBRB data checkout")
    args = parser.parse_args(argv)
    return refresh(args.commit, data=Path(args.data_dir) if args.data_dir else None)


if __name__ == "__main__":
    sys.exit(main())
