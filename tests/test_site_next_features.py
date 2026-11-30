"""The feature cards of the new front page (section ``features``): six cards, FAST first."""

from __future__ import annotations

import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NEXT = ROOT / "website" / "src" / "next"
SECTION = NEXT / "sections" / "features.html"
STRINGS = ROOT / "website" / "i18n" / "next" / "features" / "en.json"
CARD_COUNT = 6
CARD = re.compile(r'<article class="feature-card" id="feature-(\d)">(.*?)</article>', re.S)
IMG = re.compile(r'<img src="/assets/svg/feature-(\d)\.svg" alt="\{\{(features\.[a-z0-9_]+)\}\}"')
HEADING = re.compile(r"<h3>\{\{(features\.[a-z0-9_]+)\}\}</h3>")
PARAGRAPH = re.compile(r"<p>\{\{(features\.[a-z0-9_]+)\}\}</p>")
LINK = re.compile(
    r'<a href="https://github\.com/dreamference/ragon/blob/main/(docs/[a-z0-9-]+\.md)">\{\{(features\.[a-z0-9_]+)\}\}</a>'
)
PLACEHOLDER = re.compile(r"\{\{([a-z0-9_.]+)\}\}")


def _cards() -> list[tuple[str, str]]:
    return CARD.findall(SECTION.read_text(encoding="utf-8"))


def _strings() -> dict[str, str]:
    pending = NEXT / "pending" / "features.json"
    return json.loads(STRINGS.read_text(encoding="utf-8")) | json.loads(
        pending.read_text(encoding="utf-8")
    )


def test_feature_cards_six_cards_fast_first() -> None:
    cards = _cards()
    assert [number for number, _ in cards] == [str(n) for n in range(1, CARD_COUNT + 1)]
    first_heading = HEADING.search(cards[0][1])
    assert first_heading is not None
    assert _strings()[first_heading.group(1)].startswith("Fast")


def test_feature_cards_each_has_heading_two_sentences_and_picture() -> None:
    strings = _strings()
    for number, body in _cards():
        image = IMG.search(body)
        assert image is not None, f"card {number}: no <img> of /assets/svg/feature-{number}.svg"
        assert image.group(1) == number
        assert strings[image.group(2)], f"card {number}: empty alt"
        heading = HEADING.search(body)
        assert heading is not None, f"card {number}: no heading"
        assert strings[heading.group(1)], f"card {number}: empty heading"
        paragraphs = [strings[key] for key in PARAGRAPH.findall(body)]
        assert len(paragraphs) == 2, f"card {number}: needs two sentences"
        for text in paragraphs:
            assert text.endswith("."), f"card {number}: a sentence without a full stop"


def test_feature_cards_docs_links_point_to_existing_pages() -> None:
    for number, body in _cards():
        link = LINK.search(body)
        assert link is not None, f"card {number}: no docs link"
        assert (ROOT / link.group(1)).is_file(), f"card {number}: {link.group(1)} does not exist"


def test_feature_cards_strings_are_prefixed_and_present() -> None:
    strings = _strings()
    used = set(PLACEHOLDER.findall(SECTION.read_text(encoding="utf-8")))
    for key in used:
        assert key.startswith("features."), key
        assert key in strings, f"{key} missing from features/en.json"
    for key in strings:
        assert key.startswith("features."), key


def test_feature_cards_pictures_one_to_three_exist_on_disk() -> None:
    # Cards 4-6 use feature-4..6.svg, which belong to another job (sfp-r18) and land with it.
    for number in range(1, 4):
        assert (ROOT / "website" / "assets" / "svg" / f"feature-{number}.svg").is_file()


# The terminal tabs of the surfaces section: one tab per workflow the docs name.
SURFACES_SECTION = NEXT / "sections" / "surfaces.html"
SURFACES_SCRIPT = NEXT / "js" / "surfaces.js"
SURFACES_STRINGS = ROOT / "website" / "i18n" / "next" / "surfaces" / "en.json"
TAB = re.compile(
    r'<button type="button" role="tab" id="([a-z0-9-]+)" aria-controls="([a-z0-9-]+)"'
    r' aria-selected="(true|false)" tabindex="(0|-1)">'
)
PANEL = re.compile(
    r'<div class="terminal-panel" role="tabpanel" id="([a-z0-9-]+)" aria-labelledby="([a-z0-9-]+)"( hidden)?>'
)
TERMINAL_COMMANDS = (
    "ragon",
    'ragon exec "Reply with the single word: ready"',
    "ragon-admin init",
    "ragon-admin night pause",
)


def _surfaces_section() -> str:
    return SURFACES_SECTION.read_text(encoding="utf-8")


def test_terminal_tabs_one_tab_per_documented_workflow() -> None:
    section = _surfaces_section()
    tabs = TAB.findall(section)
    assert len(tabs) == len(TERMINAL_COMMANDS), "one tab per workflow the docs name"
    assert section.count('role="tab"') == len(tabs)
    panels = {panel_id: labelled_by for panel_id, labelled_by, _ in PANEL.findall(section)}
    assert len(panels) == len(tabs)
    for tab_id, controls, _, _ in tabs:
        assert controls in panels, f"tab {tab_id} controls a missing panel {controls}"
        assert panels[controls] == tab_id, f"panel {controls} is not labelled by tab {tab_id}"


def test_terminal_tabs_roles_selection_and_focus() -> None:
    section = _surfaces_section()
    assert section.count('role="tablist"') == 1
    tabs = TAB.findall(section)
    assert [selected for _, _, selected, _ in tabs] == ["true"] + ["false"] * (len(tabs) - 1)
    assert [index for _, _, _, index in tabs] == ["0"] + ["-1"] * (len(tabs) - 1)
    hidden = [bool(flag) for _, _, flag in PANEL.findall(section)]
    assert hidden == [False] + [True] * (len(tabs) - 1), "only the first panel shows at first"


def test_terminal_tabs_strings_prefixed_and_present() -> None:
    strings = json.loads(SURFACES_STRINGS.read_text(encoding="utf-8"))
    used = set(PLACEHOLDER.findall(_surfaces_section()))
    assert used, "the section uses no strings"
    for key in used:
        assert key.startswith("surfaces."), f"{key} is not prefixed with the section id"
        assert strings.get(key), f"{key} is missing or empty in en.json"
    for key in strings:
        assert key.startswith("surfaces."), f"{key} is not prefixed with the section id"


def test_terminal_tabs_commands_appear_in_docs() -> None:
    strings = json.loads(SURFACES_STRINGS.read_text(encoding="utf-8"))
    docs = "\n".join(path.read_text(encoding="utf-8") for path in (ROOT / "docs").glob("*.md"))
    commands = [
        strings[f"surfaces.t{number}_cmd"] for number in range(1, len(TERMINAL_COMMANDS) + 1)
    ]
    assert commands == list(TERMINAL_COMMANDS)
    for command in commands:
        assert command in docs, f"{command!r} is not in the docs"


def test_terminal_tabs_script_moves_with_arrow_keys() -> None:
    script = SURFACES_SCRIPT.read_text(encoding="utf-8")
    for key in ('"ArrowRight"', '"ArrowLeft"', '"Home"', '"End"'):
        assert key in script, f"the tabs do not handle {key}"
    assert "preventDefault" in script
    assert 'setAttribute("aria-selected"' in script


PHONE_SVG = ROOT / "website" / "assets" / "svg" / "phone-status.svg"
SESSION = ROOT / "website" / "demo" / "session.json"
MESSENGERS_DOC = ROOT / "docs" / "messengers.md"
DOCS_STATUS = "🐦 Working on it…"
SVG_NS = "{http://www.w3.org/2000/svg}"


def _svg_texts() -> list[str]:
    root = ET.fromstring(PHONE_SVG.read_text(encoding="utf-8"))
    return ["".join(node.itertext()) for node in root.iter(f"{SVG_NS}text")]


def test_phone_status_svg_carries_the_status_as_text() -> None:
    root = ET.fromstring(PHONE_SVG.read_text(encoding="utf-8"))
    assert root.find(f"{SVG_NS}image") is None
    assert "<image" not in PHONE_SVG.read_text(encoding="utf-8")
    texts = _svg_texts()
    assert texts, "the svg has no text elements"
    assert any(text.strip() for text in texts)


def test_phone_status_text_is_the_session_status_frame_else_the_docs_example() -> None:
    # session.json is a placeholder: its frames are terminal lines. A status frame is one line starting with the bird.
    frames = json.loads(SESSION.read_text(encoding="utf-8"))["frames"]
    status_lines = [
        line.strip()
        for frame in frames
        for line in frame["text"].splitlines()
        if line.startswith("🐦")
    ]
    if status_lines:
        expected = status_lines[-1]
    else:
        assert DOCS_STATUS in MESSENGERS_DOC.read_text(encoding="utf-8")
        expected = DOCS_STATUS
    assert expected in _svg_texts()


def test_phone_status_row_uses_the_svg_not_a_bitmap() -> None:
    section = (NEXT / "sections" / "surfaces.html").read_text(encoding="utf-8")
    assert 'data="/assets/svg/phone-status.svg"' in section
    assert "<img" not in section
    assert not re.search(r"\.(png|jpe?g|gif|webp)\b", section, re.IGNORECASE)
    assert '<object class="phone"' in section


def test_phone_status_strings_stay_prefixed_with_the_section_id() -> None:
    strings = json.loads(
        (ROOT / "website" / "i18n" / "next" / "surfaces" / "en.json").read_text(encoding="utf-8")
    )
    assert all(key.startswith("surfaces.") for key in strings), sorted(strings)


# The picture motion of the surfaces pictures: they start on scroll, run 1.2-1.6 s, and reduced motion
# turns every animation and smooth scroll off (motion.css and motion.js; no strings).
MOTION_CSS = NEXT / "css" / "motion.css"
MOTION_JS = NEXT / "js" / "motion.js"
DURATION = re.compile(r"animation-duration:\s*([0-9.]+)s;")


def _css_block(text: str, query: str) -> str:
    start = text.index(query)
    return text[start : text.index("\n}\n", start) + 3]


def test_picture_motion_files_exist_and_every_surface_picture_is_observed() -> None:
    assert MOTION_CSS.is_file() and MOTION_JS.is_file()
    figures = re.findall(
        r'<figure class="surface-pic ', SURFACES_SECTION.read_text(encoding="utf-8")
    )
    assert len(figures) == 5
    script = MOTION_JS.read_text(encoding="utf-8")
    assert '".surface-pic"' in script
    assert "IntersectionObserver" in script and "isIntersecting" in script
    assert '"is-visible"' in script and "unobserve" in script


def test_picture_motion_durations_are_between_1_2_and_1_6_seconds() -> None:
    durations = [float(value) for value in DURATION.findall(MOTION_CSS.read_text(encoding="utf-8"))]
    assert durations, "motion.css must set the picture animation duration"
    assert all(1.2 <= value <= 1.6 for value in durations), durations


def test_picture_motion_starts_on_scroll_and_stays_paused_until_then() -> None:
    css = MOTION_CSS.read_text(encoding="utf-8")
    paused = _css_block(css, ".surface-pic .anim {")
    running = _css_block(css, ".surface-pic.is-visible .anim {")
    assert "animation-play-state: paused;" in paused
    assert "animation-play-state: running;" in running


def test_picture_motion_reduced_motion_turns_animation_and_smooth_scroll_off() -> None:
    css = MOTION_CSS.read_text(encoding="utf-8")
    reduced = _css_block(css, "@media (prefers-reduced-motion: reduce) {")
    assert "animation: none !important;" in reduced
    assert "scroll-behavior: auto !important;" in reduced
    smooth = _css_block(css, "@media (prefers-reduced-motion: no-preference) {")
    assert "scroll-behavior: smooth;" in smooth
    assert "smooth" not in reduced


def test_picture_motion_adds_no_strings_and_no_other_page_files() -> None:
    for path in (MOTION_CSS, MOTION_JS):
        assert "{{" not in path.read_text(encoding="utf-8")
    assert not (ROOT / "website" / "i18n" / "next" / "motion").exists()
