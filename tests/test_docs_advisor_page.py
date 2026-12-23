"""The advisor has a user page in the site navigation that names it a preview."""

from __future__ import annotations

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_advisor_page_is_listed_says_preview_and_is_not_thin() -> None:
    """The advisor page is linked from the navigation, says preview and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "terminal" / "advisor.md").read_text(encoding="utf-8")

    assert ": terminal/advisor.md\n" in nav
    assert page.startswith("# Advisor (preview)\n")
    assert len(page.split()) >= 250


def test_advisor_page_says_setup_is_not_in_this_build_and_what_is_sent() -> None:
    """The page states what the build does: no engine program, sessions ask only after setup, the diff is sent."""
    page = (REPO / "docs" / "terminal" / "advisor.md").read_text(encoding="utf-8")
    engine = (REPO / "dreamference" / "cli" / "advisor_command.py").read_text(encoding="utf-8")
    launcher = "".join(
        path.read_text(encoding="utf-8") for path in (REPO / "ragon-rs" / "src").glob("*.rs")
    )
    ask = (REPO / "ragon-rs" / "advise" / "src" / "hook.rs").read_text(encoding="utf-8")

    # When a release brings the engine program, the page has to say so.
    assert "ProcessAdvisorEngine(" in engine
    assert "`ragon-glm53-pair`, and releases do not include it yet" in page
    assert "hook_registration" in launcher and "|| !env.set_up" in launcher
    assert 'git_diff(cwd, "HEAD")' in ask and 'let mut args = vec!["diff"];' in ask
    assert "ragon_safegit::command(cwd, &args)" in ask

    assert "This release cannot set the advisor up yet" in page
    assert "ragon-admin advisor setup --half" not in page
    assert "Once an advisor is set up on a node, new sessions on that node also ask it" in page
    assert "also sends your messages in that session and its steps" in page
    assert "uncommitted changes (`git diff HEAD`" in page
