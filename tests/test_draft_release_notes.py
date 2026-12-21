import json
import subprocess
import sys
from pathlib import Path
from typing import Final

SCRIPT: Final = Path(__file__).resolve().parents[1] / "scripts" / "draft_release_notes.py"
TRACKER: Final = "https://github.com/dreamference/ragon-tracker/issues"


def draft(payload: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), "--milestone", "0.9.12"],
        input=payload,
        text=True,
        capture_output=True,
        check=False,
    )


def issue(
    number: int,
    title: str,
    *areas: str,
    state: str = "closed",
    milestone: str = "0.9.12",
) -> dict[str, object]:
    return {
        "number": number,
        "title": title,
        "state": state,
        "milestone": {"title": milestone},
        "labels": [{"name": f"area:{area}"} for area in areas],
    }


def test_unsorted_fixture_produces_the_exact_draft() -> None:
    result = draft(
        json.dumps(
            [
                issue(31, "Tidy output"),
                issue(19, "Output alignment", "cli"),
                issue(8, "Current work", "web", state="open"),
                issue(9, "Old work", "cli", milestone="0.9.11"),
                issue(5, "Fix [label]\n<em> and *mode*", "web", "cli"),
                {**issue(10, "Build PR", "ci-build"), "pull_request": {}},
            ]
        )
    )
    title = r"Fix \[label\] &lt;em&gt; and \*mode\*"
    assert result.returncode == 0, result.stderr
    assert result.stdout == (
        "# Release notes draft for 0.9.12\n\n"
        "## cli\n\n"
        f"- {title} ([#5]({TRACKER}/5))\n"
        f"- Output alignment ([#19]({TRACKER}/19))\n\n"
        "## web\n\n"
        f"- {title} ([#5]({TRACKER}/5))\n\n"
        "## Other\n\n"
        f"- Tidy output ([#31]({TRACKER}/31))\n"
    )


def test_an_empty_train_says_no_closed_issues() -> None:
    result = draft("[]")
    assert result.returncode == 0, result.stderr
    assert (
        result.stdout
        == "# Release notes draft for 0.9.12\n\nNo closed issues for this milestone.\n"
    )


def test_invalid_json_fails_with_a_nonzero_exit() -> None:
    result = draft("[")
    assert result.returncode != 0
    assert "Cannot read issue JSON" in result.stderr
