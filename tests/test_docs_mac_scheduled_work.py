"""Regression checks for the platform guidance on the published docs pages."""

from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


@pytest.mark.xfail(strict=True, reason="bug #5694: qualify Linux scheduling commands and point Mac users to Scheduled")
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
