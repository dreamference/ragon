"""Tests of the new front page's design tokens (spec §1), read from its shared stylesheet."""

from __future__ import annotations

import json
import re
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
BASE_CSS = REPO / "website" / "src" / "next" / "css" / "tokens.css"
OLD_STYLE = REPO / "website" / "style.css"


def _block(css: str, selector: str) -> dict[str, str]:
    """Return the custom properties declared in the first block for ``selector``."""
    match = re.search(re.escape(selector) + r"\s*\{([^}]*)\}", css)
    assert match, f"no {selector} block in tokens.css"
    return dict(re.findall(r"(--[\w-]+)\s*:\s*([^;]+);", match.group(1)))


def _root() -> dict[str, str]:
    return _block(BASE_CSS.read_text(encoding="utf-8"), ":root")


def _light() -> dict[str, str]:
    return _root()


def _dark() -> dict[str, str]:
    return _block(BASE_CSS.read_text(encoding="utf-8"), "[data-theme=dark]")


def test_tokens_header_height_and_blur() -> None:
    root = _root()
    assert root["--header-height"].strip() == "57px"
    assert root["--header-blur"].strip() == "8px"


def test_tokens_header_background_is_95_percent() -> None:
    for block in (_root(), _dark()):
        match = re.fullmatch(
            r"rgba\(\s*[\d\s,]+,\s*0?\.95\s*\)", block["--color-header-bg"].strip()
        )
        assert match, block["--color-header-bg"]


def test_tokens_radii_are_6_and_8_with_full_pills() -> None:
    root = _root()
    assert root["--radius-button"].strip() == "6px"
    assert root["--radius-card"].strip() == "8px"
    assert root["--radius-pill"].strip() == "9999px"


def test_tokens_transitions_are_150_200_and_300_ms() -> None:
    root = _root()
    assert root["--transition-fast"].strip() == "150ms"
    assert root["--transition-base"].strip() == "200ms"
    assert root["--transition-slow"].strip() == "300ms"


def test_tokens_no_shadows() -> None:
    assert _root()["--shadow"].strip() == "none"
    assert "box-shadow" not in BASE_CSS.read_text(encoding="utf-8")


def test_tokens_light_is_the_default_and_dark_overrides_colours() -> None:
    root, dark = _root(), _dark()
    assert root["--color-bg"].strip() == "#ffffff"
    assert root["--color-ink"].strip() == "#171717"
    assert dark["--color-bg"].strip() == "#0a0a0a"
    assert dark["--color-ink"].strip() == "#fafafa"
    # The dark block only overrides colours; geometry and timing stay in :root.
    assert not any(name.startswith(("--radius", "--transition", "--header")) for name in dark)


def test_tokens_accent_is_the_old_ragon_orange() -> None:
    old = OLD_STYLE.read_text(encoding="utf-8")
    old_accent = re.search(r"--accent:\s*(#[0-9a-fA-F]{6})\s*;", old)
    assert old_accent, "old style.css no longer names --accent"
    assert _root()["--color-accent"].strip().lower() == old_accent.group(1).lower()
    assert _dark()["--color-accent"].strip().lower() == old_accent.group(1).lower()


SECTION = REPO / "website" / "src" / "next" / "sections" / "top.html"
TOP_CSS = REPO / "website" / "src" / "next" / "css" / "top.css"
TOP_STRINGS = REPO / "website" / "i18n" / "next" / "top" / "en.json"


def _rule(css: str, selector: str) -> dict[str, str]:
    body = re.search(re.escape(selector) + r"\s*\{([^}]*)\}", css)
    assert body, f"{selector} has no rule in top.css"
    pairs = re.findall(r"([a-z-]+)\s*:\s*([^;]+);", body.group(1))
    return {name: value.strip() for name, value in pairs}


def test_header_is_sticky_and_57_px_high() -> None:
    css = TOP_CSS.read_text(encoding="utf-8")
    rule = _rule(css, ".top")
    assert rule["position"] == "sticky"
    assert rule["top"] == "0"
    assert rule["height"] == "var(--header-height)"
    assert _root()["--header-height"].strip() == "57px"


def test_header_dropdown_buttons_are_32_px_high_with_8_px_radius() -> None:
    css = TOP_CSS.read_text(encoding="utf-8")
    rule = _rule(css, ".top-btn")
    assert rule["height"] == "32px"
    assert rule["border-radius"] == "var(--radius-card)"
    assert _root()["--radius-card"].strip() == "8px"


def test_header_top_links_are_features_platforms_resources_then_plain_docs() -> None:
    html = SECTION.read_text(encoding="utf-8")
    summaries = re.findall(r'<summary class="top-btn">\{\{(top\.[a-z_]+)\}\}</summary>', html)
    assert summaries == ["top.features", "top.platforms", "top.resources", "top.community"]
    # Docs is a plain link, not a dropdown: it sits outside every <details>.
    plain = re.search(r'<a class="top-btn top-plain" href="[^"]+">\{\{top\.docs\}\}</a>', html)
    assert plain, "Docs is not a plain top-btn link"
    assert html.count("<details") == 4
    assert html.index("</details>") < plain.start()


def test_header_identifies_the_product_with_its_bird_and_name() -> None:
    html = SECTION.read_text(encoding="utf-8")
    assert 'class="top-logo" href="/next/"' in html
    assert "/assets/svg/bird.svg" in html and ">Ragon</a>" in html


def test_header_star_button_links_to_the_repository_with_no_count() -> None:
    html = SECTION.read_text(encoding="utf-8")
    star = re.search(r'<a class="top-btn top-star" href="([^"]+)"[^>]*>(.*?)</a>', html)
    assert star, "no star button"
    assert star.group(1) == "https://github.com/dreamference/ragon"
    visible = re.sub(r"<[^>]+>", "", star.group(2))
    assert not re.search(r"\d", visible), "the star button shows a number"


def _known_strings() -> set[str]:
    """Every key of the new page's strings: the old language file, each section's file, each pending file."""
    keys = set(json.loads((REPO / "website" / "i18n" / "en.json").read_text(encoding="utf-8")))
    for path in (REPO / "website" / "i18n" / "next").glob("*/en.json"):
        keys |= set(json.loads(path.read_text(encoding="utf-8")))
    for path in (REPO / "website" / "src" / "next" / "pending").glob("*.json"):
        keys |= set(json.loads(path.read_text(encoding="utf-8")))
    return keys


def test_header_strings_live_in_the_next_i18n_under_the_section_prefix() -> None:
    html = SECTION.read_text(encoding="utf-8")
    used = set(re.findall(r"\{\{([a-z_.0-9]+)\}\}", html))
    strings = json.loads(TOP_STRINGS.read_text(encoding="utf-8"))
    pending = json.loads(
        (TOP_STRINGS.parents[3] / "src" / "next" / "pending" / "top.json").read_text(
            encoding="utf-8"
        )
    )
    assert used, "the header uses no strings"
    assert all(key.startswith("top.") for key in strings)
    own = {key for key in used if key.startswith("top.")}
    assert own <= set(strings) | set(pending)
    # The panel items name themselves with the strings of the section they point at, so they stay translated.
    assert used <= _known_strings()
    assert "<script" not in html and "style=" not in html


TOP_JS = REPO / "website" / "src" / "next" / "js" / "top.js"


def test_dropdown_panels_are_700_px_wide_absolute_flat_and_start_at_44_px() -> None:
    rule = _rule(TOP_CSS.read_text(encoding="utf-8"), ".top-menu-list")
    assert rule["position"] == "absolute"
    assert rule["top"] == "44px"
    assert rule["width"] == "700px"
    assert rule["border-radius"] == "0"
    assert rule["box-shadow"] == "none"
    assert rule["transition"] == "none"


def test_dropdown_menus_are_not_positioned_so_the_panel_hangs_from_the_header() -> None:
    rule = _rule(TOP_CSS.read_text(encoding="utf-8"), ".top-menu")
    assert rule["position"] == "static"


def test_dropdown_opens_on_click_and_on_hover_for_a_fine_pointer() -> None:
    script = TOP_JS.read_text(encoding="utf-8")
    assert '"click"' in script
    assert '"mouseenter"' in script and '"mouseleave"' in script
    assert "(hover: hover)" in script


def test_dropdown_enter_opens_and_escape_closes_back_to_the_button() -> None:
    script = TOP_JS.read_text(encoding="utf-8")
    assert '"Enter"' in script
    assert '"Escape"' in script
    assert "buttonOf(menu).focus()" in script


def test_dropdown_aria_expanded_follows_the_open_state() -> None:
    script = TOP_JS.read_text(encoding="utf-8")
    assert 'setAttribute("aria-expanded"' in script
    assert '"toggle"' in script
    assert "menu.open ?" in script


def test_dropdown_script_is_plain_javascript_with_no_inline_handlers() -> None:
    html = SECTION.read_text(encoding="utf-8")
    assert "onclick" not in html and "onkeydown" not in html
    script = TOP_JS.read_text(encoding="utf-8")
    assert "<script" not in script and "innerHTML" not in script


COMPACT_CONTAINER = "@container (max-width: 1085px) {"


def _compact_block(css: str) -> str:
    """Return the body of the compact header container-query block in top.css."""
    start = css.index(COMPACT_CONTAINER) + len(COMPACT_CONTAINER)
    end = css.index("\n}", start)
    return css[start:end]


def test_phone_menu_button_is_40_by_40_px_with_8_px_radius() -> None:
    rule = _rule(_compact_block(TOP_CSS.read_text(encoding="utf-8")), ".top-menu-toggle")
    assert rule["width"] == "40px"
    assert rule["height"] == "40px"
    assert rule["border-radius"] == "8px"


def test_compact_menu_collapses_from_content_and_container_without_absolute_bar_items() -> None:
    css = TOP_CSS.read_text(encoding="utf-8")
    assert _rule(css, ".top")["container-type"] == "inline-size"
    assert _rule(css, ".top-menu-toggle")["display"] == "none"
    assert _rule(_compact_block(css), ".top-menu-toggle")["display"] == "inline-flex"
    assert _rule(css, ".top.is-compact .top-menu-toggle")["display"] == "inline-flex"
    assert "@media (max-width: 1023px)" not in css
    assert "@media (min-width: 1024px)" not in css
    for selector in (".top-logo", ".top-theme", ".top-star", ".top-langmenu"):
        assert _rule(css, selector).get("position") != "absolute"


def test_phone_menu_open_grows_the_sticky_header_to_410_px() -> None:
    rule = _rule(TOP_CSS.read_text(encoding="utf-8"), ".top.is-open")
    assert rule["height"] == "410px"


def test_phone_menu_panel_is_full_width_and_inside_the_header() -> None:
    css = TOP_CSS.read_text(encoding="utf-8")
    panel = _rule(css, ".top.is-open .top-nav")
    assert panel["position"] == "absolute"
    assert panel["left"] == "0" and panel["right"] == "0"
    assert panel["top"] == "var(--header-height)"
    assert panel["display"] == "flex"
    # The panel sits inside the header, so it is absolute under the sticky .top.
    assert _rule(css, ".top")["position"] == "sticky"


def test_phone_menu_script_toggles_the_open_class_and_aria_expanded() -> None:
    script = TOP_JS.read_text(encoding="utf-8")
    assert '"is-open"' in script
    assert 'setAttribute("aria-expanded"' in script
    assert '"click"' in script and '"Escape"' in script
    assert "innerHTML" not in script and "<script" not in script


THEME_JS = REPO / "website" / "src" / "next" / "js" / "theme.js"


def test_theme_is_light_by_default_and_dark_only_when_stored_as_dark() -> None:
    script = THEME_JS.read_text(encoding="utf-8")
    assert 'stored() === "dark" ? "dark" : "light"' in script
    assert _root()["--color-bg"].strip() == "#ffffff"
    assert _dark()["--color-bg"].strip() == "#0a0a0a"


def test_theme_switch_sits_in_the_top_bar_after_docs_before_the_star() -> None:
    html = SECTION.read_text(encoding="utf-8")
    switch = re.search(
        r'<button type="button" class="top-btn top-theme" aria-pressed="true" '
        r'aria-label="\{\{top\.theme_light\}\}">',
        html,
    )
    assert switch, "no theme switch button in the top bar"
    assert html.index("top.docs") < switch.start() < html.index("top-star")
    assert html.count("top-theme") == 1


def test_theme_choice_is_stored_in_local_storage_under_front_theme() -> None:
    script = THEME_JS.read_text(encoding="utf-8")
    assert '"front.theme"' in script
    assert "window.localStorage.setItem(KEY, theme)" in script
    assert "window.localStorage.getItem(KEY)" in script


def test_theme_never_sets_a_cookie() -> None:
    code = "\n".join(
        line
        for line in THEME_JS.read_text(encoding="utf-8").splitlines()
        if not line.lstrip().startswith("//")
    )
    assert "cookie" not in code.lower()


def test_theme_switch_label_is_a_top_string_in_the_next_i18n() -> None:
    html = SECTION.read_text(encoding="utf-8")
    strings = json.loads(TOP_STRINGS.read_text(encoding="utf-8"))
    assert strings["top.theme_light"] == "Light"
    assert "{{top.theme_light}}" in html
    assert all(key.startswith("top.") for key in strings)


def test_theme_script_toggles_the_theme_attribute_and_aria_pressed() -> None:
    script = THEME_JS.read_text(encoding="utf-8")
    assert 'root.setAttribute("data-theme", theme)' in script
    assert 'setAttribute("aria-pressed"' in script
    assert "<script" not in script and "innerHTML" not in script


LANG_JS = REPO / "website" / "src" / "next" / "js" / "lang.js"
LANGUAGES = REPO / "website" / "src" / "languages.json"


def _builder() -> object:
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "top_builder", REPO / "website" / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.WebsiteBuilder


def _built_menu(code: str) -> str:
    """Return the language switcher of a built page, as the builder writes it."""
    languages = json.loads(LANGUAGES.read_text(encoding="utf-8"))
    current = next(lang for lang in languages if lang["code"] == code)
    return _builder().lang_menu(current, languages, "Language")


def _lang_links(code: str = "en") -> list[tuple[str, str, str]]:
    """Return ``(href, lang, visible name)`` for each link of the switcher."""
    return re.findall(
        r'<a href="([^"]+)" hreflang="[^"]+" lang="([^"]+)"(?: dir="rtl")?(?: aria-current="true")?>([^<]+)</a>',
        _built_menu(code),
    )


def test_lang_switch_lists_all_twenty_languages_in_their_own_script() -> None:
    languages = json.loads(LANGUAGES.read_text(encoding="utf-8"))
    links = _lang_links()
    assert len(links) == 20 == len(languages)
    for language, (href, lang, name) in zip(languages, links, strict=True):
        assert href == f"/next/{language['code']}/"
        assert lang == language.get("html", language["code"])
        assert name == language["name"]


def test_lang_switch_marks_right_to_left_languages_with_dir() -> None:
    assert re.findall(r'<a href="([^"]+)"[^>]* dir="rtl"', _built_menu("en")) == [
        "/next/ar/",
        "/next/ur/",
    ]


def test_lang_switch_marks_the_current_language_and_shows_its_name() -> None:
    for code in ("en", "ar", "ja"):
        menu = _built_menu(code)
        assert menu.count('aria-current="true"') == 1
        assert re.search(rf'<a href="/next/{code}/"[^>]* aria-current="true">', menu)
        languages = json.loads(LANGUAGES.read_text(encoding="utf-8"))
        name = next(lang["name"] for lang in languages if lang["code"] == code)
        assert "<span" in menu and f">{name}</span></summary>" in menu
        assert f'aria-label="Language: {name}"' in menu


def test_lang_switch_is_plain_links_in_the_top_bar_between_the_menus_and_docs() -> None:
    html = SECTION.read_text(encoding="utf-8")
    assert html.count("[[langmenu]]") == 1
    assert "<select" not in html and "top-lang" not in html
    assert html.index("{{top.resources}}") < html.index("[[langmenu]]") < html.index("{{top.docs}}")
    menu = _built_menu("en")
    assert "<script" not in menu and "onclick" not in menu and "<select" not in menu


def test_lang_switch_label_is_a_top_string_in_the_next_i18n() -> None:
    strings = json.loads(TOP_STRINGS.read_text(encoding="utf-8"))
    assert strings["top.lang_label"] == "Language"


def test_lang_switch_root_goes_to_first_browser_language_the_site_has() -> None:
    script = LANG_JS.read_text(encoding="utf-8")
    assert "navigator.languages" in script
    assert 'window.location.replace("/next/" + primary + "/" + tail)' in script
    assert 'split("-")[0]' in script
    assert "ROOT.test(path)" in script


def test_lang_switch_root_stays_english_when_no_browser_language_matches() -> None:
    script = LANG_JS.read_text(encoding="utf-8")
    root_branch = script[script.index("if (ROOT.test(path))") : script.index("var summary")]
    assert root_branch.count("location.replace") == 1
    assert "ROOT = /^\\/next\\/?(index\\.html)?$/" in script


def test_lang_switch_arrow_keys_move_between_the_links() -> None:
    script = LANG_JS.read_text(encoding="utf-8")
    for key in ("ArrowDown", "ArrowUp", "Home", "End"):
        assert key in script
    assert "<script" not in script and "innerHTML" not in script


def test_a_stored_dark_choice_is_kept_and_the_dark_logo_mark_follows_it() -> None:
    script = THEME_JS.read_text(encoding="utf-8")
    assert 'stored() === "dark"' in script
    assert "remember(next)" in script
    css = (REPO / "website" / "src" / "next" / "css" / "editor.css").read_text(encoding="utf-8")
    assert "[data-theme=dark] #editor .integration-mark .mark-dark { display: block; }" in css


def test_docs_palette_lists_the_light_scheme_first() -> None:
    text = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    assert text.index("scheme: default") < text.index("scheme: slate")


def test_light_default_keeps_the_skip_link_and_terminal_prompt_readable() -> None:
    css = REPO / "website" / "src" / "next" / "css"
    assert "color: #0a0a0a;" in (css / "base.css").read_text(encoding="utf-8")
    surfaces = (css / "surfaces.css").read_text(encoding="utf-8")
    assert ".terminal-prompt {\n  color: var(--color-accent-ink);" in surfaces
