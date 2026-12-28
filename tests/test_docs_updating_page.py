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

    assert "Linux node" in bridge
    assert "ragon update" not in bridge
    assert "[Updating a release](#updating-a-release)" in bridge
    after_preview = bridge.split("```", 2)[2]
    assert "sudo systemctl start <unit>" in after_preview
    assert "has no `rekey-bridges`" in after_preview
    assert "#updating-a-release" in after_preview and "--role node" in after_preview
    assert "check the bridge" in after_preview.lower() and "ragon signal status" in after_preview
