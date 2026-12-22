import json
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

SCRIPT: Final = Path(__file__).resolve().parents[1] / "scripts" / "draft_release_notes.py"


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
    state_reason: str = "completed",
    milestone: str = "0.9.12",
    extra_labels: tuple[str, ...] = (),
) -> dict[str, object]:
    return {
        "number": number,
        "title": title,
        "state": state,
        "state_reason": state_reason,
        "milestone": {"title": milestone},
        "labels": [{"name": name} for name in (*(f"area:{area}" for area in areas), *extra_labels)],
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
        f"- {title}\n"
        "- Output alignment\n\n"
        "## web\n\n"
        f"- {title}\n\n"
        "## Other\n\n"
        "- Tidy output\n"
    )


@pytest.mark.parametrize(
    "state_reason, extra_labels",
    [
        ("not_planned", ()),
        ("completed", ("duplicate",)),
        ("completed", ("wontfix",)),
    ],
)
def test_unshipped_issues_are_excluded(state_reason: str, extra_labels: tuple[str, ...]) -> None:
    excluded = issue(
        1, "Unshipped work", "cli", state_reason=state_reason, extra_labels=extra_labels
    )
    shipped = issue(2, "Shipped work", "cli")
    result = draft(json.dumps([excluded, shipped]))
    assert result.returncode == 0, result.stderr
    assert result.stdout == "# Release notes draft for 0.9.12\n\n## cli\n\n- Shipped work\n"


def test_security_title_does_not_export_a_private_issue_link() -> None:
    private_url = "https://github.com/dreamference/ragon-tracker/issues/17#issuecomment-1"
    result = draft(
        json.dumps([issue(2, f"Harden handling from {private_url}", extra_labels=("security",))])
    )
    assert result.returncode == 0, result.stderr
    assert "Harden handling" in result.stdout
    assert "dreamference/ragon-tracker" not in result.stdout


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


@pytest.mark.parametrize("field", ["state", "labels", "number", "title"])
def test_a_missing_required_field_is_a_usage_error(field: str) -> None:
    malformed = issue(2, "Malformed", "cli")
    del malformed[field]
    assert_usage_error(malformed, field)


@pytest.mark.parametrize(
    "malformed, message",
    [
        (1, "expected an object"),
        ({**issue(2, "Malformed"), "number": True}, "number must be an integer"),
        ({**issue(2, "Malformed"), "labels": [{}]}, "labels must be an array"),
        ({**issue(2, "Malformed"), "milestone": 1}, "milestone must be null"),
        ({**issue(2, "Malformed"), "state_reason": []}, "state_reason must be null"),
    ],
)
def test_a_malformed_issue_is_a_usage_error(malformed: object, message: str) -> None:
    assert_usage_error(malformed, message)


def assert_usage_error(malformed: object, message: str) -> None:
    result = draft(json.dumps([issue(1, "Shipped", "cli"), malformed]))
    assert result.returncode == 2
    assert not result.stdout
    assert f"Issue item 2: {message}" in result.stderr
    assert "Traceback" not in result.stderr
