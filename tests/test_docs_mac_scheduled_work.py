"""Regression checks for the platform guidance on the published docs pages."""

from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


def test_scheduled_work_guides_disclose_mac_cli_limits() -> None:
    docs = ROOT / "docs"
    desktop = (docs / "apps" / "desktop" / "automations.md").read_text(encoding="utf-8")
    queue = (docs / "night-shift" / "queue-tasks.md").read_text(encoding="utf-8")
    manage = (docs / "night-shift" / "manage.md").read_text(encoding="utf-8")

    before_setup, after_setup = desktop.split("## Turn it on", 1)
    assert "On Linux" in before_setup and "scheduled-tasks.md#on-a-mac" in before_setup
    assert "On Linux, `ragon automations doctor`" in after_setup
    assert "`ragon web status`" in after_setup.split("## Pause or delete one", 1)[1]

    repeat = queue.split("## Repeat a task", 1)[1].split("```", 1)[0]
    autofill = queue.split("## Let it find its own work", 1)[1].split("```", 1)[0]
    assert "Linux nodes only" in repeat
    assert "Linux nodes only" in autofill
    assert "Linux nodes only" in manage.split("## Start a run now", 1)[0]


@pytest.mark.parametrize(
    ("page", "heading", "setup", "nodes"),
    [
        ("night-shift/scheduled-tasks.md", "## On a Mac", "ragon web start", "../nodes"),
        ("apps/desktop/automations.md", "## Turn it on", "1. Add this", "../../nodes"),
    ],
    ids=["scheduled-tasks", "desktop-automations"],
)
def test_scheduled_desktop_creation_discloses_standalone_mac_account_requirement(
    page: str, heading: str, setup: str, nodes: str
) -> None:
    text = (ROOT / "docs" / page).read_text(encoding="utf-8")
    prerequisites = text.split(heading, 1)[1].split(setup, 1)[0]
    assert "account that this machine's Ragon web server serves" in prerequisites
    assert "cannot save an automation from the desktop app" in prerequisites
    assert f"]({nodes}/mac.md#mac-node-limitations)" in prerequisites
    assert "A Mac node in a cluster also refuses the desktop app's sign-in." in prerequisites
    assert "use the primary's web UI" in prerequisites
    assert "#sign-in-from-the-command-line" not in prerequisites
