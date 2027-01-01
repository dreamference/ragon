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


@pytest.mark.xfail(strict=True, reason="bug #6085: Mac guides omit the Desktop account requirement")
def test_scheduled_desktop_creation_discloses_standalone_mac_account_requirement() -> None:
    docs = ROOT / "docs"
    scheduled = (docs / "night-shift" / "scheduled-tasks.md").read_text(encoding="utf-8")
    desktop = (docs / "apps" / "desktop" / "automations.md").read_text(encoding="utf-8")

    mac_prerequisites = scheduled.split("## On a Mac", 1)[1].split("ragon web start", 1)[0]
    desktop_prerequisites = desktop.split("## Turn it on", 1)[1].split("1. Add this", 1)[0]
    for prerequisites, nodes in (
        (mac_prerequisites, "../nodes"),
        (desktop_prerequisites, "../../nodes"),
    ):
        assert "account that this machine's Ragon web server serves" in prerequisites
        assert "cannot save an automation from the desktop app" in prerequisites
        assert f"]({nodes}/mac.md#mac-node-limitations)" in prerequisites
        assert f"]({nodes}/accounts.md#sign-in-from-the-command-line)" in prerequisites
