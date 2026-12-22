"""specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md against tracker #215 and the tree it describes."""

import json
import re
from pathlib import Path

import pytest

from dreamference.admin.update_power_actions import ROLLBACK_SUFFIX, SIBLING_BINARIES

REPO = Path(__file__).resolve().parent.parent
NAME = "DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md"
SPEC = REPO / "specs" / NAME


def _section(number: int) -> str:
    """The text of the spec's section `number`, without the next heading."""
    text = SPEC.read_text(encoding="utf-8")
    return re.split(r"^## ", text, flags=re.MULTILINE)[number]


def _rows(text: str) -> dict[str, list[str]]:
    """Table rows by their first cell."""
    cells = [line.strip("|").split("|") for line in text.splitlines() if line.startswith("|")]
    return {row[0].strip(" *"): [cell.strip() for cell in row[1:]] for row in cells}


def test_the_index_and_the_watchdog_spec_link_it():
    for page in ("README.md", "DREAMFERENCE_PRIMARY_WATCHDOG.md"):
        assert NAME in (REPO / "specs" / page).read_text(encoding="utf-8"), page


def test_it_names_the_command_and_the_switch_that_is_off():
    text = _section(1)
    assert "`ragon update --rollback`" in _rows(text)
    assert "`[features] update_rollback`, off by default" in text


def test_every_platform_says_what_is_kept():
    kept = _rows(_section(3).split("**Kept files per platform.**")[1])
    for platform in ("Spark", "AMD Linux", "Mac", "Windows"):
        assert all(kept[platform]), platform


def test_the_review_findings_and_owner_points_stay_open():
    # The note was rejected with these open; closing one means changing the status line too.
    assert "**Not frozen:**" in _section(0)
    findings = _rows(_section(8))
    for finding, issue in (("R1", "#219"), ("R2", "#218"), ("R3", "#198")):
        assert issue in findings[finding][-1], finding
    points = _rows(_section(9))
    assert all(points[str(number)][-1] for number in range(1, 8))


@pytest.mark.parametrize(("issue", "letter"), [(216, "B"), (217, "C"), (218, "D"), (219, "E")])
def test_every_sub_issue_has_numbered_tests(issue: int, letter: str):
    part = _section(10).split(f"**#{issue} (59-{letter})")[1].split("\n**#")[0]
    numbers = [int(n) for n in re.findall(rf"^- {letter}(\d+)\. ", part, flags=re.MULTILINE)]
    assert numbers == list(range(1, len(numbers) + 1)) and numbers


def test_what_it_says_about_today_is_in_the_tree():
    # §2, §3 and §7 name these; a change to one of them makes the spec stale.
    sources = {
        "ragon-rs/src/update.rs": ('".install.lock"', "WINDOWS_SANDBOX_HELPERS"),
        "ragon-rs/src/mac_node_update.rs": ('"/usr/local/lib/ragon"', '"ragon.previous"'),
        "ragon-rs/src/node_update.rs": ('"previous"', '"current"'),
        "install.sh": (".local/share/dreamference/ragon", ".local/share/dreamference/venv"),
    }
    for path, names in sources.items():
        text = (REPO / path).read_text(encoding="utf-8")
        for name in names:
            assert name in text, (path, name)
    assert ROLLBACK_SUFFIX == ".rollback"
    assert "ragon-node-monitor" not in SIBLING_BINARIES
    policy = (REPO / "ragon-rs/web/policy.json").read_text(encoding="utf-8")
    assert '"update.rollback"' in json.dumps(json.loads(policy))
