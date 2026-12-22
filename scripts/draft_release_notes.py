#!/usr/bin/env python3
r"""Draft owner-editable Markdown from a JSON array of tracker issues on stdin.

To read the 0.9.12 milestone (tracker milestone number 1), run:

    set -o pipefail
    gh api --paginate --slurp 'repos/dreamference/ragon-tracker/issues?milestone=1&state=closed&per_page=100' \
        | jq 'add // []' | python3 scripts/draft_release_notes.py --milestone 0.9.12

Use a saved JSON array on stdin for a credential-free dry run. When saving a
reduced snapshot, keep state_reason and the issue labels so unshipped work can
be excluded. Edit the draft before sharing.
"""

from __future__ import annotations

import argparse
import html
import json
import re
import sys
from collections import defaultdict
from typing import Final

CLOSED: Final = "closed"
PULL_REQUEST: Final = "pull_request"
UNSHIPPED_LABELS: Final = frozenset({"duplicate", "wontfix"})
OTHER: Final = "Other"
AREA_LABEL: Final = re.compile(r"area:([a-z0-9]+(?:-[a-z0-9]+)*)")
MARKDOWN: Final = re.compile(r"([\\`*_~\[\]])")
TRACKER_ISSUE_URL: Final = re.compile(
    r"https?://github\.com/dreamference/ragon-tracker/issues/[0-9]+[^\s<>\])]*",
    re.IGNORECASE,
)


def validate_issue(issue: object) -> None:
    """Raise ValueError for the first malformed field or container."""
    if not isinstance(issue, dict):
        raise ValueError("expected an object")
    for field in ("state", "title"):
        if not isinstance(issue.get(field), str):
            raise ValueError(f"{field} must be a string")
    if type(issue.get("number")) is not int:
        raise ValueError("number must be an integer")
    labels = issue.get("labels")
    if not isinstance(labels, list) or not all(
        isinstance(label, dict) and isinstance(label.get("name"), str) for label in labels
    ):
        raise ValueError("labels must be an array of objects with string names")
    milestone = issue.get("milestone")
    if milestone is not None and (
        not isinstance(milestone, dict) or not isinstance(milestone.get("title"), str)
    ):
        raise ValueError("milestone must be null or an object with a string title")
    if issue.get("state_reason") is not None and not isinstance(issue["state_reason"], str):
        raise ValueError("state_reason must be null or a string")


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
    for index, issue in enumerate(issues, start=1):
        try:
            validate_issue(issue)
        except ValueError as exc:
            parser.error(f"Issue item {index}: {exc}")

    sys.stdout.write(render_notes(issues, milestone))


def render_notes(issues: list[dict], milestone: str) -> str:
    """Render validated issues as a deterministic Markdown draft."""
    groups: dict[str, list[tuple[int, str]]] = defaultdict(list)
    for issue in issues:
        if issue["state"] != CLOSED or PULL_REQUEST in issue:
            continue
        if issue.get("state_reason") not in (None, "completed"):
            continue
        if (issue.get("milestone") or {}).get("title") != milestone:
            continue
        labels = {label["name"] for label in issue["labels"]}
        if labels & UNSHIPPED_LABELS:
            continue
        areas = {match[1] for label in labels if (match := AREA_LABEL.fullmatch(label))}
        title = TRACKER_ISSUE_URL.sub("[private issue]", issue["title"])
        title = MARKDOWN.sub(r"\\\1", html.escape(" ".join(title.split()), quote=False))
        for area in areas or {OTHER}:
            groups[area].append((issue["number"], title))

    lines = [f"# Release notes draft for {milestone}"]
    for area in sorted(groups, key=lambda area: (area == OTHER, area)):
        lines.extend(("", f"## {area}", ""))
        lines.extend(f"- {title}" for _, title in sorted(groups[area]))
    if not groups:
        lines.extend(("", "No closed issues for this milestone."))
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    main()
