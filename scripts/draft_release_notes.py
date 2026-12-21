#!/usr/bin/env python3
r"""Draft owner-editable Markdown from a JSON array of tracker issues on stdin.

To read the 0.9.12 milestone (tracker milestone number 1), run:

    set -o pipefail
    gh api --paginate --slurp 'repos/dreamference/ragon-tracker/issues?milestone=1&state=closed&per_page=100' \
        | jq 'add // []' | python3 scripts/draft_release_notes.py --milestone 0.9.12

Use a saved JSON array on stdin for a credential-free dry run. Issue titles and
area labels are used as supplied by the tracker. Edit the draft before sharing.
"""

from __future__ import annotations

import argparse
import html
import json
import re
import sys
from collections import defaultdict
from typing import Final

TRACKER: Final = "https://github.com/dreamference/ragon-tracker/issues"
CLOSED: Final = "closed"
PULL_REQUEST: Final = "pull_request"
OTHER: Final = "Other"
AREA_LABEL: Final = re.compile(r"area:([a-z0-9]+(?:-[a-z0-9]+)*)")
MARKDOWN: Final = re.compile(r"([\\`*_~\[\]])")


def main() -> None:
    """Print a deterministic notes draft for one milestone."""
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--milestone", required=True, help="Exact tracker milestone title")
    milestone = parser.parse_args().milestone
    try:
        issues = json.load(sys.stdin)
    except ValueError as exc:
        parser.error(f"Cannot read issue JSON: {exc}")
    if not isinstance(issues, list):
        parser.error("Expected a JSON array of issues on stdin")

    groups: dict[str, list[tuple[int, str]]] = defaultdict(list)
    for issue in issues:
        if issue["state"] != CLOSED or PULL_REQUEST in issue:
            continue
        if (issue.get("milestone") or {}).get("title") != milestone:
            continue
        areas = {
            match[1] for label in issue["labels"] if (match := AREA_LABEL.fullmatch(label["name"]))
        }
        title = MARKDOWN.sub(r"\\\1", html.escape(" ".join(issue["title"].split()), quote=False))
        for area in areas or {OTHER}:
            groups[area].append((issue["number"], title))

    lines = [f"# Release notes draft for {milestone}"]
    for area in sorted(groups, key=lambda area: (area == OTHER, area)):
        lines.extend(("", f"## {area}", ""))
        lines.extend(
            f"- {title} ([#{number}]({TRACKER}/{number}))" for number, title in sorted(groups[area])
        )
    if not groups:
        lines.extend(("", "No closed issues for this milestone."))
    sys.stdout.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
