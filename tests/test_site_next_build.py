"""Tests of the new front page's build: the sections, the strings and the switch's effect on the old pages."""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import struct
import subprocess
from pathlib import Path
from types import ModuleType

import pytest

WEBSITE = Path(__file__).resolve().parent.parent / "website"
SECTION_IDS = [
    "top",
    "hero",
    "hero-machines",
    "hero-demo",
    "features",
    "surfaces",
    "docs-map",
    "editor",
    "platforms",
    "rbrb",
    "proof",
    "comparison",
    "faq",
    "cta",
    "footer",
]
ID_ATTRIBUTE = re.compile(r'<(?:section|header|footer) id="([a-z-]+)"')


def _load_builder() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BUILDER = _load_builder().WebsiteBuilder
LANGUAGES = BUILDER.languages()
CODES = [lang["code"] for lang in LANGUAGES]


def test_next_scaffold_ids_appear_in_order_for_every_language(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        assert ID_ATTRIBUTE.findall(page) == SECTION_IDS, code
    root = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    assert ID_ATTRIBUTE.findall(root) == SECTION_IDS


def test_next_scaffold_writes_concatenated_css_and_js(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("WEBSITE_COOKIES", raising=False)
    BUILDER.build_next(tmp_path)
    src = WEBSITE / "src" / "next"
    css = (tmp_path / "next" / "next.css").read_text(encoding="utf-8")
    js = (tmp_path / "next" / "next.js").read_text(encoding="utf-8")
    assert (
        css
        == "\n".join(
            p.read_text(encoding="utf-8").rstrip("\n") for p in sorted((src / "css").glob("*.css"))
        )
        + "\n"
    )
    assert css.strip() and js.strip()
    assert js == (
        "\n".join(
            p.read_text(encoding="utf-8").rstrip("\n")
            for p in sorted((src / "js").glob("*.js"))
            if p.name != "consent.js"
        )
        + "\n"
    )
    page = (tmp_path / "next" / "en" / "index.html").read_text(encoding="utf-8")
    assert '<link rel="stylesheet" href="/next/next.css">' in page
    assert '<script src="/next/next.js" defer></script>' in page
    assert "/style.css" not in page and "/init.js" not in page


def test_next_scaffold_shows_the_top_tagline() -> None:
    english = json.loads(
        (WEBSITE / "i18n" / "next" / "top" / "en.json").read_text(encoding="utf-8")
    )
    assert english["top.tagline"] == "Nothing leaves the machine."
    assert all(key.startswith("top.") for key in english)
    page = BUILDER.render_next(LANGUAGES[0], LANGUAGES)
    assert "Nothing leaves the machine." in page
    assert '<header id="top" class="top">' in page


def test_next_scaffold_old_pages_are_byte_identical_with_the_switch_on_and_off(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # With the front switch set to "old" (the old layout), WEBSITE_NEXT changes nothing outside next/; the
    # committed old pages are kept under old/<code>/.
    monkeypatch.setenv("WEBSITE_FRONT", "old")
    en = next(lang for lang in BUILDER.languages() if lang["code"] == "en")
    root = BUILDER.render(en, BUILDER.languages(), True).encode("utf-8")
    for value in (None, "1"):
        out = tmp_path / ("on" if value else "off")
        if value is None:
            monkeypatch.delenv("WEBSITE_NEXT", raising=False)
        else:
            monkeypatch.setenv("WEBSITE_NEXT", value)
        BUILDER.build(out)
        for code in CODES:
            committed = (WEBSITE / "old" / code / "index.html").read_bytes()
            assert (out / code / "index.html").read_bytes() == committed, (value, code)
        assert (out / "index.html").read_bytes() == root, value
    assert (tmp_path / "on" / "next" / "index.html").exists()
    assert not (tmp_path / "off" / "next").exists()


def test_next_scaffold_names_a_key_defined_twice() -> None:
    with pytest.raises(ValueError, match=r"'top\.tagline' is defined twice"):
        BUILDER.merge_strings([("a.json", {"top.tagline": "x"}), ("b.json", {"top.tagline": "y"})])


def _drop_keys_of_one_language(monkeypatch: pytest.MonkeyPatch, code: str, keys: list[str]) -> None:
    original = BUILDER.next_strings

    def without_keys(language_code: str) -> dict[str, str]:
        strings = original(language_code)
        if language_code == code:
            for key in keys:
                strings.pop(key)
        return strings

    monkeypatch.setattr(BUILDER, "next_strings", without_keys)


def test_missing_string_names_the_language_and_the_key(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _drop_keys_of_one_language(monkeypatch, "de", ["top.tagline"])
    with pytest.raises(KeyError, match=r"language de .*top\.tagline"):
        BUILDER.build_next(tmp_path)


def test_missing_string_lists_every_missing_key(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _drop_keys_of_one_language(monkeypatch, "de", ["meta.title", "top.tagline"])
    with pytest.raises(KeyError) as info:
        BUILDER.build_next(tmp_path)
    message = str(info.value)
    assert "language de " in message, message
    assert "meta.title" in message and "top.tagline" in message, message
    assert "language en" not in message, message


def test_next_scaffold_string_keys_carry_their_section_prefix() -> None:
    for path in (WEBSITE / "i18n" / "next").glob("*/*.json"):
        section = path.parent.name
        keys = json.loads(path.read_text(encoding="utf-8"))
        assert keys, path
        assert all(key.startswith(f"{section}.") for key in keys), path


def _page_with_reference(monkeypatch: pytest.MonkeyPatch, reference: str) -> None:
    original = BUILDER.render_next

    def referencing(language: dict[str, object], languages: list[dict[str, object]]) -> str:
        return original(language, languages) + f'<img src="{reference}" alt="">'

    monkeypatch.setattr(BUILDER, "render_next", referencing)


def test_size_budget_shipped_page_is_under_the_budget(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    assert (tmp_path / "next" / "en" / "index.html").exists()


def test_size_budget_names_the_page_and_its_size(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    (tmp_path / "assets").mkdir()
    (tmp_path / "assets" / "big.bin").write_bytes(b"x" * (201 * 1024))
    _page_with_reference(monkeypatch, "/assets/big.bin")
    with pytest.raises(ValueError) as info:
        BUILDER.build_next(tmp_path)
    message = str(info.value)
    first = f"next/{CODES[0]}/index.html"
    assert first in message, message
    assert re.search(rf"{first} with its assets is \d{{6,}} bytes", message), message
    assert "KB" in message and "200" in message, message
    assert not (tmp_path / "next" / CODES[0] / "index.html").exists()


def test_size_budget_counts_a_demo_file_once_per_page(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    (tmp_path / "demo").mkdir()
    (tmp_path / "demo" / "session.json").write_bytes(b"x" * (120 * 1024))
    original = BUILDER.render_next

    def referencing_twice(language: dict[str, object], languages: list[dict[str, object]]) -> str:
        return original(language, languages) + (
            '<script>fetch("/demo/session.json");fetch("/demo/session.json");</script>'
        )

    monkeypatch.setattr(BUILDER, "render_next", referencing_twice)
    # Counted twice this would be about 240 KB and fail; counted once it is about 120 KB.
    written = BUILDER.build_next(tmp_path)
    assert (tmp_path / "next" / "en" / "index.html") in written


def test_size_budget_is_checked_before_any_page_is_written(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    (tmp_path / "assets").mkdir()
    (tmp_path / "assets" / "big.bin").write_bytes(b"x" * (201 * 1024))
    _page_with_reference(monkeypatch, "/assets/big.bin")
    with pytest.raises(ValueError, match="over the"):
        BUILDER.build_next(tmp_path)
    assert not any((tmp_path / "next").glob("*/index.html"))
    assert not (tmp_path / "next" / "index.html").exists()


@pytest.mark.parametrize("section", SECTION_IDS)
def test_string_placeholder_takes_every_section_prefix(section: str) -> None:
    placeholder = _load_builder().STRING_PLACEHOLDER
    match = placeholder.fullmatch("{{" + section + ".title}}")
    assert match is not None and match.group(1) == f"{section}.title", section


COOKIE_MARKER = "ragonConsent"
COOKIE_CALL = re.compile(r"document\.cookie|setCookie|Set-Cookie", re.IGNORECASE)
BANNER_MARKUP = re.compile(r'(?:class|id)="[^"]*(?:consent|cookie)', re.IGNORECASE)


def _build_site(out: Path, monkeypatch: pytest.MonkeyPatch, cookies: str | None) -> None:
    monkeypatch.setenv("WEBSITE_NEXT", "1")
    if cookies is None:
        monkeypatch.delenv("WEBSITE_COOKIES", raising=False)
    else:
        monkeypatch.setenv("WEBSITE_COOKIES", cookies)
    BUILDER.build(out)


def _built_texts(out: Path) -> dict[Path, str]:
    return {
        path: path.read_text(encoding="utf-8")
        for path in out.rglob("*")
        if path.is_file() and path.suffix in {".html", ".js", ".css"}
    }


def test_cookie_switch_off_builds_no_consent_script(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _build_site(tmp_path, monkeypatch, None)
    texts = _built_texts(tmp_path)
    assert COOKIE_MARKER not in "".join(texts.values())
    assert not any(COOKIE_CALL.search(text) for text in texts.values())
    assert not any(
        BANNER_MARKUP.search(text) for path, text in texts.items() if "next" in path.parts
    )


def test_cookie_switch_on_puts_consent_js_in_next_js_only(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _build_site(tmp_path, monkeypatch, "1")
    texts = _built_texts(tmp_path)
    holders = sorted(
        path.relative_to(tmp_path).as_posix()
        for path, text in texts.items()
        if COOKIE_MARKER in text
    )
    assert holders == ["next/next.js"]
    consent = (WEBSITE / "src" / "next" / "js" / "consent.js").read_text(encoding="utf-8")
    assert consent.rstrip("\n") in (tmp_path / "next" / "next.js").read_text(encoding="utf-8")
    assert not any(
        BANNER_MARKUP.search(text) for path, text in texts.items() if "next" in path.parts
    )


def test_cookie_switch_leaves_old_pages_byte_identical(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _build_site(tmp_path / "off", monkeypatch, None)
    _build_site(tmp_path / "on", monkeypatch, "1")
    for code in CODES:
        name = "index.html" if code == "en" else f"{code}/index.html"
        committed = (WEBSITE / name).read_bytes()
        assert (tmp_path / "off" / name).read_bytes() == committed, code
        assert (tmp_path / "on" / name).read_bytes() == committed, code
    assert not any(COOKIE_CALL.search(text) for text in _built_texts(tmp_path / "on").values())


CONSENT_JS = WEBSITE / "src" / "next" / "js" / "consent.js"


def test_gpc_dnt_reads_both_browser_signals_and_the_stored_opt_out() -> None:
    source = CONSENT_JS.read_text(encoding="utf-8")
    guard = source[source.index("function optedOut()") : source.index("function optOut()")]
    assert "navigator.globalPrivacyControl === true" in guard
    assert "navigator.doNotTrack" in guard
    assert "storedOptOut()" in guard
    assert 'OPT_OUT_KEY = "front.optout"' in source


def test_gpc_dnt_guard_precedes_every_cookie_write() -> None:
    source = CONSENT_JS.read_text(encoding="utf-8")
    guard = source.index("function optedOut()")
    assert source.index("isOptedOut: optedOut") > guard
    assert all(match.start() > guard for match in COOKIE_CALL.finditer(source))


def test_gpc_dnt_optout_is_stored_until_cleared() -> None:
    source = CONSENT_JS.read_text(encoding="utf-8")
    opt_out = source[source.index("function optOut()") : source.index("function clearOptOut()")]
    clear = source[source.index("function clearOptOut()") : source.index("window.ragonConsent")]
    assert "localStorage.setItem(OPT_OUT_KEY" in opt_out
    assert "localStorage.removeItem(OPT_OUT_KEY" in clear
    assert "cookiesAllowed: false" in source


PRIVACY_STRINGS = json.loads(
    (WEBSITE / "i18n" / "next" / "privacy" / "en.json").read_text(encoding="utf-8")
)


def test_privacy_page_is_built_for_every_language(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "privacy" / "index.html").read_text(encoding="utf-8")
        assert '<main id="privacy">' in page, code
        assert "[[" not in page and "{{" not in page, code
        assert f'<html lang="{BUILDER.html_lang(LANGUAGES[CODES.index(code)])}"' in page, code


def _privacy_entity(code: str) -> str:
    """The legal-entity line of one language's privacy page, falling back to English as the builder does."""
    own = WEBSITE / "i18n" / "next" / "privacy" / f"{code}.json"
    source = own if own.exists() else WEBSITE / "i18n" / "next" / "privacy" / "en.json"
    return json.loads(source.read_text(encoding="utf-8"))["privacy.entity"]


def test_privacy_page_names_no_legal_entity_until_one_is_set(tmp_path: Path) -> None:
    assert PRIVACY_STRINGS["privacy.entity"] == "not yet named"
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "privacy" / "index.html").read_text(encoding="utf-8")
        entity = _privacy_entity(code)
        assert entity in page, code
        assert f"<span>{entity}</span>" in page, code


def test_privacy_page_states_the_cookie_facts_of_the_spec(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "en" / "privacy" / "index.html").read_text(encoding="utf-8")
    for key in ("cookies", "no_banner", "gpc", "optout"):
        assert PRIVACY_STRINGS[f"privacy.{key}"] in page, key
    assert "Global Privacy Control" in PRIVACY_STRINGS["privacy.gpc"]
    assert "Do Not Track" in PRIVACY_STRINGS["privacy.gpc"]


def test_privacy_page_consent_paragraph_is_the_spec_wording(tmp_path: Path) -> None:
    assert PRIVACY_STRINGS["privacy.consent"] == (
        "In the EU and the UK, the rules ask for consent before these cookies are set. "
        "The site does not show a consent prompt in this build; the consent component "
        "exists as an optional row and is off."
    )
    BUILDER.build_next(tmp_path)
    page = (tmp_path / "next" / "en" / "privacy" / "index.html").read_text(encoding="utf-8")
    assert page.count("the rules ask for consent") == 1


def test_privacy_page_has_no_consent_banner(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "privacy" / "index.html").read_text(encoding="utf-8")
        assert BANNER_MARKUP.search(page) is None, code
        assert "<dialog" not in page.lower(), code


def test_privacy_page_strings_are_prefixed_and_the_sources_stay_in_next() -> None:
    assert PRIVACY_STRINGS and all(key.startswith("privacy.") for key in PRIVACY_STRINGS)
    template = WEBSITE / "src" / "next" / "privacy.html"
    assert "[[section:" not in template.read_text(encoding="utf-8")


RBRB_DATA = WEBSITE.parent / "docs" / "rbrb.json"


def _rbrb_points() -> list[dict[str, object]]:
    return json.loads(RBRB_DATA.read_text(encoding="utf-8"))["points"]


def _rbrb_section(page: str) -> str:
    match = re.search(r'<section id="rbrb".*?</section>', page, re.DOTALL)
    assert match is not None
    return match.group(0)


def test_rbrb_curve_is_inline_svg_with_one_dot_per_week(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        section = _rbrb_section(
            (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        )
        assert "<svg" in section and "<img" not in section and "rbrb.svg" not in section, code
        assert section.count('class="rbrb-dot') == len(_rbrb_points()), code


def test_rbrb_source_is_named_in_a_comment() -> None:
    text = (WEBSITE / "src" / "next" / "sections" / "rbrb.html").read_text(encoding="utf-8")
    assert re.search(r"<!--[^>]*docs/rbrb\.json", text), (
        "the source comment must name docs/rbrb.json"
    )


def test_rbrb_latest_value_sits_behind_the_marker(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    closed = [p for p in _rbrb_points() if not p.get("provisional")][-1]
    ragon = closed["ragon_generated_tokens"]
    share = 100.0 * ragon / (ragon + closed["other_generated_tokens"])
    for code in CODES:
        section = _rbrb_section(
            (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        )
        assert f'<!-- rbrb:latest --><span class="rbrb-value">{share:.2f} %</span>' in section, code
        assert str(closed["week"]) in section, code


def test_rbrb_is_eight_of_twelve_columns_and_stacks_under_768_px() -> None:
    css = (WEBSITE / "src" / "next" / "css" / "rbrb.css").read_text(encoding="utf-8")
    assert re.search(r"\.rbrb-figure\s*\{[^}]*grid-column:\s*1 / span 8;", css)
    assert re.search(r"\.rbrb-text\s*\{[^}]*grid-column:\s*9 / span 4;", css)
    phone = css[css.index("@media (max-width: 767px)") :]
    assert re.search(r"\.rbrb-text,\s*\.rbrb-figure\s*\{[^}]*grid-column:\s*1;", phone)


OG_SVG = WEBSITE / "assets" / "og" / "main.svg"
OG_PNG = WEBSITE / "assets" / "og" / "main.png"
OG_META = re.compile(r'<meta property="og:image" content="([^"]+)">')
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
SITE_ORIGIN = "https://ragon.dreamference.ai"


def _og_images(page: str) -> list[str]:
    return OG_META.findall(page)


def _png_size(data: bytes) -> tuple[int, int]:
    assert data[:8] == PNG_SIGNATURE
    return struct.unpack(">II", data[16:24])


def test_og_image_svg_is_drawn_with_the_headline_and_no_raster() -> None:
    svg = OG_SVG.read_text(encoding="utf-8")
    assert 'width="1200" height="630"' in svg
    assert "Nothing leaves" in svg and "the machine." in svg
    assert "<image" not in svg and "data:image" not in svg


def test_og_image_committed_png_is_the_share_size() -> None:
    assert _png_size(OG_PNG.read_bytes()) == (1200, 630)


def test_og_image_page_links_the_png_and_its_size(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        assert _og_images(page) == [f"{SITE_ORIGIN}/assets/og/main.png"], code
        assert '<meta property="og:image:width" content="1200">' in page, code
        assert '<meta property="og:image:height" content="630">' in page, code


def test_og_image_renders_the_same_size_from_the_svg(tmp_path: Path) -> None:
    if shutil.which("rsvg-convert") is None:
        pytest.skip("no SVG renderer (rsvg-convert) on PATH: the render check is skipped")
    target = tmp_path / "main.png"
    subprocess.run(
        ["rsvg-convert", "-w", "1200", "-h", "630", "-f", "png", "-o", str(target), str(OG_SVG)],
        check=True,
        timeout=60,
    )
    assert _png_size(target.read_bytes()) == (1200, 630)


def test_og_image_falls_back_to_the_old_png_while_the_png_is_missing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(BUILDER, "og_image_path", classmethod(lambda cls: "/assets/og.png"))
    BUILDER.build_next(tmp_path)
    for code in CODES:
        page = (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")
        assert _og_images(page) == [f"{SITE_ORIGIN}/assets/og.png"], code


def test_og_image_is_on_the_main_page_only(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    for code in CODES:
        privacy = (tmp_path / "next" / code / "privacy" / "index.html").read_text(encoding="utf-8")
        assert _og_images(privacy) == [], code
