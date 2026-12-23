"""The real-browser web test must run in the release build, not only exist."""

from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
BUILD = (ROOT / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")
TEST = (ROOT / "ragon-rs" / "web" / "tests" / "browser_e2e.rs").read_text(encoding="utf-8")
PUBLIC = (ROOT / "ragon-rs" / "web" / "tests" / "public_browser.rs").read_text(encoding="utf-8")
EMERGENCY = (ROOT / "ragon-rs" / "web" / "tests" / "admin_emergency.rs").read_text(encoding="utf-8")
RUN = "--test browser_e2e --test public_browser --test admin_emergency --test public_deny_cli -- --ignored"


def test_the_release_build_runs_the_ignored_browser_test_after_installing_chromium():
    assert "#[ignore" in TEST and "#[ignore" in PUBLIC and "#[ignore" in EMERGENCY
    run = BUILD.index(RUN)
    assert "playwright install" in BUILD[:run], "Chromium is installed before the test"
    assert 'RAGON_BROWSER_E2E_ROOT="$GITHUB_WORKSPACE"' in BUILD[run - 600 : run]
    assert "RAGON_BROWSER_E2E_MODULES" in BUILD[run - 600 : run]


def test_the_test_names_the_step_that_runs_it():
    assert "release-build.yml" in TEST
    assert "release-build.yml" in PUBLIC


def test_the_browser_step_embeds_the_built_ui():
    steps = yaml.safe_load(BUILD)["jobs"]["ragon"]["steps"]
    (browser,) = (
        step for step in steps if step.get("name") == "Test the web pages in a real browser"
    )
    assert 'RAGON_WEB_UI_DIST="$GITHUB_WORKSPACE/desktop/ui/dist"' in browser["run"]


def test_browser_ask_chat_e2e_drives_real_composer_streaming_stop_and_reopen():
    ask_driver = (ROOT / "scripts" / "qa" / "web_browser_ask_drive.mjs").read_text(encoding="utf-8")
    assert (
        "async fn browser_ask_chat_streams_stops_and_survives_reopen_on_an_installed_build()"
        in TEST
    )
    assert "scripts/qa/web_browser_ask_drive.mjs" in TEST
    assert (
        '".composer textarea[aria-label=\\"Message\\"]"' in ask_driver
        or "'.composer textarea[aria-label=\"Message\"]'" in ask_driver
    )
    assert "item/agentMessage/delta" in ask_driver
    assert "turn/interrupt" in ask_driver
    assert "verify_thread:" in ask_driver
    assert "restart_web" in ask_driver
