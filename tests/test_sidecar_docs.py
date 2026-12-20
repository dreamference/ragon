"""SC15: the sidecar node pages exist, are in the nav, and stay honest and anonymous."""

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
PAGES = ("sidecars", "windows-sidecars", "mac-sidecars")
SPEC = (ROOT / "specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md").read_text(encoding="utf-8")


def _text(name: str) -> str:
    return (ROOT / "docs/nodes" / f"{name}.md").read_text(encoding="utf-8")


def test_pages_are_in_nav_and_labelled_planned() -> None:
    nav = (ROOT / "mkdocs.yml").read_text(encoding="utf-8")
    for name in PAGES:
        assert f"nodes/{name}.md" in nav
        assert "Planned for 0.9.11" in _text(name)
        assert "New in 0.9.10" not in _text(name)


def test_0910_pages_do_not_mention_the_sidecars() -> None:
    for page in ("windows", "mac"):
        text = (ROOT / "docs/nodes" / f"{page}.md").read_text(encoding="utf-8")
        # The shipped Mac node service has its own LaunchDaemon in 0.9.10.
        if page == "mac":
            text = text.replace("the LaunchDaemon `ai.dreamference.ragon-node`", "the node service")
        assert "WSL2 distribution" not in text and "LaunchDaemon" not in text


def test_sidecar_table_matches_the_spec_ports() -> None:
    text = _text("sidecars")
    for port in ("8888", "8768"):
        assert port in text and port in SPEC
    for name in ("Web search", "Image search", "Speech-to-text", "Forge"):
        assert f"| {name} |" in text


def test_one_reboot_and_no_docker_desktop_requirement() -> None:
    assert "one reboot" in _text("sidecars")
    win = _text("windows-sidecars")
    assert "never reboot" in _text("sidecars") or "does not reboot" in win
    assert "-WhatIf" in win and "Docker Desktop is never required" in win
    assert "no reboot" in _text("mac-sidecars")


def test_no_address_host_or_person_in_the_text() -> None:
    for name in PAGES:
        text = _text(name)
        assert not re.search(r"\b\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}\b", text)
        assert not re.search(r"/home/|/Users/|C:\\Users|\.local\b|@\w+\.\w+", text)


def test_planned_pages_render_links_to_the_shipped_node_instructions():
    from xml.etree import ElementTree

    markdown = pytest.importorskip("markdown")

    for page, target in (("mac-sidecars", "mac.md"), ("windows-sidecars", "windows.md")):
        paragraph = _text(page).split("\n\n")[1]
        rendered = ElementTree.fromstring(markdown.markdown(paragraph, extensions=["md_in_html"]))
        assert [a.get("href") for a in rendered.iter("a")] == [target]
        assert rendered.findtext("strong") == "Planned for 0.9.11"
