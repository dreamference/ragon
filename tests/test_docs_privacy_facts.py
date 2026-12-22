"""Check the privacy facts the docs must state, and the targets of the moved-anchor links."""

import re
from pathlib import Path

DOCS = Path(__file__).resolve().parent.parent / "docs"


def _text(page: str) -> str:
    return (DOCS / page).read_text(encoding="utf-8")


def test_the_privacy_page_says_which_messengers_can_read_the_messages():
    row = next(
        line for line in _text("reference/privacy.md").splitlines() if "paired messenger" in line
    )
    assert "Telegram, Discord, KakaoTalk and WeChat can read your messages" in row
    assert "Signal's Note to Self is end-to-end encrypted" in row


def test_each_messenger_the_service_can_read_says_so_on_its_page():
    for name, service in (
        ("telegram", "Telegram"),
        ("discord", "Discord"),
        ("kakaotalk", "Kakao"),
        ("wechat", "Tencent"),
    ):
        assert f"{service} can read messages and answers" in _text(f"apps/messengers/{name}.md")


def test_the_privacy_page_warns_about_mail_and_repository_hooks():
    page = _text("reference/privacy.md")
    assert "mail as untrusted input" in page
    assert "`.git/hooks`" in page


def test_every_moved_anchor_points_at_a_heading_that_exists():
    targets = re.findall(
        r'"[\w.-]+":\s*"([\w/-]+)/#([\w-]+)"', _text("javascripts/moved-anchors.js")
    )
    assert targets
    missing = []
    for page, anchor in targets:
        path = DOCS / f"{page}.md"
        headings = (
            re.findall(r"^#+ (.+)$", path.read_text(encoding="utf-8"), re.M)
            if path.is_file()
            else []
        )
        anchors = set()
        for heading in headings:
            explicit = re.search(r"\{#([\w-]+)\}\s*$", heading)
            slug = re.sub(r"[^\w\s-]", "", heading.lower()).strip()
            anchors.add(explicit.group(1) if explicit else re.sub(r"[-\s]+", "-", slug))
        if anchor not in anchors:
            missing.append(f"{page}#{anchor}")
    assert not missing
