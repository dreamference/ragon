"""Check the privacy facts the docs must state, and the targets of the moved-anchor links."""

import json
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


ROOT = DOCS.parent
NOT_COVERED = "reference/privacy/#air-gapped-sessions"


def test_no_public_text_says_the_air_gap_turns_all_of_it_off():
    """The air gap has limits the privacy page names; no FAQ may deny them (tracker #3267)."""
    english = [DOCS / "community/faq.md", ROOT / "README.md", ROOT / "website/index.html"]
    english += [ROOT / "website/en/index.html", ROOT / "website/old/index.html"]
    english += [ROOT / "website/old/en/index.html"]
    english += [ROOT / "website/i18n/en.json", ROOT / "website/i18n/next/faq/en.json"]
    claim = re.compile(r"all of it is off|turns all of it off", re.IGNORECASE)
    assert not [str(path) for path in english if claim.search(path.read_text(encoding="utf-8"))]


def test_every_faq_answer_on_the_air_gap_links_what_it_does_not_cover():
    faq = _text("community/faq.md")
    answer = faq.partition("### Does anything ever reach the internet?")[2].partition("\n###")[0]
    assert "../reference/privacy.md#air-gapped-sessions" in answer
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    answer = readme.partition("Does anything ever go out to the internet?")[2]
    assert NOT_COVERED in answer.partition("</details>")[0]
    website = ROOT / "website"
    codes = [
        entry["code"] for entry in json.loads((website / "src/languages.json").read_text("utf-8"))
    ]
    for code in codes:
        for path, key in (
            (website / "i18n/next/faq" / f"{code}.json", "faq.a4"),
            (website / "i18n" / f"{code}.json", "faq.p11"),
        ):
            assert NOT_COVERED in json.loads(path.read_text(encoding="utf-8"))[key], (code, key)
        for page in (website / code / "index.html", website / "old" / code / "index.html"):
            assert NOT_COVERED in page.read_text(encoding="utf-8"), page
    assert NOT_COVERED in (website / "index.html").read_text(encoding="utf-8")


def test_the_air_gap_command_stands_whole_in_every_language():
    """No translation may glue its words to the command's tag (tracker #3267)."""
    website = ROOT / "website"
    glued = re.compile(r"[A-Za-z]<code>/airgapped|/airgapped on</code>[A-Za-z]")
    for entry in json.loads((website / "src/languages.json").read_text("utf-8")):
        code = entry["code"]
        texts = {
            f"{path.parent.name}/{path.name} {key}": json.loads(path.read_text("utf-8"))[key]
            for path, key in (
                (website / "i18n/next/faq" / f"{code}.json", "faq.a4"),
                (website / "i18n" / f"{code}.json", "faq.p11"),
            )
        }
        for page in (website / code / "index.html", website / "old" / code / "index.html"):
            texts[str(page.relative_to(ROOT))] = page.read_text(encoding="utf-8")
        for name, text in texts.items():
            assert "<code>/airgapped on</code>" in text, name
            assert not glued.search(text), name
