"""Automations Phase 10 documentation tests: user guide details, developer notes, and AGENTS.md."""

from __future__ import annotations

from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[1]
AGENTS = REPO / "AGENTS.md"
MKDOCS = REPO / "mkdocs.yml"
DEV_NOTES = REPO / "docs" / "dev" / "automations.md"
USER_GUIDE = REPO / "docs" / "night-shift" / "scheduled-tasks.md"
DESKTOP_GUIDE = REPO / "docs" / "apps" / "desktop" / "automations.md"


def test_developer_notes_exist_and_are_indexed_in_agents_md() -> None:
    assert DEV_NOTES.is_file()
    notes = DEV_NOTES.read_text(encoding="utf-8")
    for required in (
        "ragon-rs/automations",
        "ragon-rs/automations-sched",
        "ragon-rs/automations-runner",
        "ragon-rs/automations-cli",
        "automation.toml",
        "ragon.toml",
        "scheduler.json",
        "DEFAULT_HEARTBEAT_FLOOR_MINUTES",
        "Scheduler::tick",
        "ON_TIME_GRACE_MS",
        "validate_run_paths",
        'kind = "night"',
        "ragon-admin night migrate",
    ):
        assert required in notes, required

    agents = AGENTS.read_text(encoding="utf-8")
    assert "[automations.md](docs/dev/automations.md)" in agents


def test_scheduled_tasks_guide_covers_import_edit_permissions_airgap_phone_and_skips() -> None:
    nav = MKDOCS.read_text(encoding="utf-8")
    assert "night-shift/scheduled-tasks.md" in nav
    assert "apps/desktop/automations.md" in nav
    assert DESKTOP_GUIDE.is_file()

    guide = USER_GUIDE.read_text(encoding="utf-8")
    for required in (
        "ragon automations edit",
        "ragon automations import",
        "PAUSED",
        "--json",
        "workspace-write",
        "/airgapped",
        "/auto list",
        "/auto show",
        "/auto pause",
        "/auto resume",
        "/auto run",
        "ragon-admin night migrate --undo",
        "12 hours",
        "three skips in a row",
    ):
        assert required in guide, required


@pytest.mark.xfail(strict=True, reason="bug #5670: desktop setup omits the Windows sandbox")
def test_windows_desktop_automation_instructions_link_to_windows_setup() -> None:
    windows_setup = "../../night-shift/scheduled-tasks.md#on-windows"
    turn_it_on = DESKTOP_GUIDE.read_text(encoding="utf-8").split("## Create an automation", 1)[0]
    assert "elevated Windows sandbox" in turn_it_on
    assert f"]({windows_setup})" in turn_it_on
    desktop_use = DESKTOP_GUIDE.with_name("use.md").read_text(encoding="utf-8")
    assert f"]({windows_setup})" in desktop_use
    assert "](../../night-shift/scheduled-tasks.md#on-a-mac)" in desktop_use
