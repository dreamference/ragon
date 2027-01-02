"""Updating and going back have a page in the site navigation."""

from __future__ import annotations

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]
NODE_INSTALL: Final[str] = (
    "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh"
    " | bash -s -- --role node"
)


def test_updating_page_is_listed_and_not_thin() -> None:
    """The update page is linked from the navigation and has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "get-started" / "updating.md").read_text(encoding="utf-8")

    assert ": get-started/updating.md\n" in nav
    assert len(page.split()) >= 250


def test_updating_page_does_not_say_that_ragon_update_goes_back() -> None:
    """`ragon update` refuses an older release, so the page sends people to the installer."""
    page = (REPO / "docs" / "get-started" / "updating.md").read_text(encoding="utf-8")
    code = (REPO / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")

    assert (
        "(Some(current), Some(latest)) if current > latest => Decision::NewerThanRelease," in code
    )
    assert "`ragon update` never installs an older version" in page
    assert "installs that earlier one" not in page
    assert "bash -s -- --role client --version X.Y.Z" in page
    assert "Going back to an older node release is not a supported rollback yet." in page


def test_old_bridge_admin_recovery_points_to_node_installer() -> None:
    """`ragon update` never updates `ragon-admin`, so 0.9.9.2 bridge recovery names `install.sh` (#4883)."""
    update_rs = (REPO / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    install_sh = (REPO / "install.sh").read_text(encoding="utf-8")
    assert "rekey-bridges" not in update_rs
    assert "Run the release installer here to update it" in update_rs
    assert "admin node user rekey-bridges" in install_sh

    installation = (REPO / "docs" / "get-started" / "installation.md").read_text(encoding="utf-8")
    updating = installation.split("{#updating-a-release}", 1)[1].split("\n## ", 1)[0]
    bridge = installation.split("{#bridge-keys-from-0992}", 1)[1].split("\n## ", 1)[0]
    assert NODE_INSTALL in updating
    assert "A client has no `ragon-admin`, so `ragon update` is all it needs." in updating

    assert (
        "This applies only to a Linux node updated from 0.9.9.2 that has a Signal or Telegram"
        " bridge bound to an account." in bridge
    )
    assert "ragon update" not in bridge
    after_preview = bridge.split("```", 2)[2]
    assert "sudo systemctl start <unit>" in after_preview
    assert (
        "has no `rekey-bridges`, rerun the Linux node installer in"
        " [Updating a release](#updating-a-release)" in after_preview
    )
    # One copy of the command, in the section linked to: a second one can drift.
    assert "curl " not in bridge
    signal = next(line for line in after_preview.splitlines() if line.startswith("- Signal:"))
    assert "`ragon signal status`" in signal and "Note to Self" in signal
    telegram = next(line for line in after_preview.splitlines() if line.startswith("- Telegram:"))
    assert "`ragon chat status`" in telegram and "question to your paired Telegram bot" in telegram


def test_updating_page_says_that_old_settings_wait_for_an_admin() -> None:
    """Groups and own limits of 0.9.12 count for nobody until an admin gives them back (#6298)."""
    page = (REPO / "docs" / "get-started" / "updating.md").read_text(encoding="utf-8")
    texts = (REPO / "desktop/ui/src/admin/pages/accounts/english.ts").read_text(encoding="utf-8")
    title = "## After a primary's update from 0.9.12: groups and limits"

    assert page.count(title) == 1
    part = " ".join(page.split(title)[1].split("\n## ")[0].split())
    assert "nobody is in a group and nobody has limits of their own" in part
    assert "can have a higher limit than before, or none" in part
    assert "sign-in and the accounts do not answer until every program" in part
    for label in ("Settings without an owner", "Give to ", "Drop the settings of "):
        assert f'"{label}' in texts
        assert f"**{label.strip()}" in part
