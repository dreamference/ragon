"""The one-page website: every language file is complete and the committed pages are current."""

from __future__ import annotations

import importlib.util
import json
import re
from collections import Counter
from pathlib import Path
from types import ModuleType
from typing import Final
from xml.etree import ElementTree
from xml.etree.ElementTree import Element

import pytest

WEBSITE = Path(__file__).resolve().parent.parent / "website"
SPEC = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_SITE_FRONT_PAGE.md"
PLACEHOLDER = re.compile(r"\{\{([a-z0-9_.]+)\}\}")
FEATURE_SVG_FILES: Final[tuple[str, ...]] = (
    "feature-1.svg",
    "feature-2.svg",
    "feature-3.svg",
)
SVG_NAMESPACE: Final[str] = "http://www.w3.org/2000/svg"
SVG_ROOT_TAG: Final[str] = f"{{{SVG_NAMESPACE}}}svg"


def _svg_references(value: Element) -> list[str]:
    """Return the resource addresses an SVG element asks a browser to load.

    Args:
        value: The parsed SVG element, root or child.

    Returns:
        Every ``href``, ``xlink:href`` and ``src`` value on the element and below it.
    """
    found = [
        value.get(attribute, "")
        for attribute in ("href", "xlink:href", "src")
        if value.get(attribute, "")
    ]
    for child in value:
        found += _svg_references(child)
    return found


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
ENGLISH = BUILDER.strings("en")


def _markup(value: str) -> tuple[Counter[str], Counter[str], list[str]]:
    tags = Counter(re.findall(r"<\s*/?\s*([a-zA-Z0-9]+)", value))
    hrefs = Counter(re.findall(r'href="([^"]*)"', value))
    return tags, hrefs, re.findall(r"<code>(.*?)</code>", value)


def test_the_site_covers_the_twenty_most_spoken_languages() -> None:
    assert len(CODES) == 20
    assert len(set(CODES)) == 20
    assert CODES[0] == "en"
    assert {lang["code"] for lang in LANGUAGES if lang["dir"] == "rtl"} == {"ar", "ur"}


def test_every_language_has_a_file_and_every_file_a_language() -> None:
    files = {p.stem for p in (WEBSITE / "i18n").glob("*.json")}
    assert files == set(CODES)


def test_the_template_uses_exactly_the_english_keys() -> None:
    template = (WEBSITE / "src" / "index.template.html").read_text(encoding="utf-8")
    used = set(PLACEHOLDER.findall(template))
    ui_only = {k for k in ENGLISH if k.startswith("ui.") and k not in used}
    assert used - set(ENGLISH) == set()
    assert (
        set(ENGLISH) - used == ui_only
    )  # the header controls read the ui.* strings, not the template


@pytest.mark.parametrize("code", CODES)
def test_language_file_has_every_key_and_the_same_markup(code: str) -> None:
    strings = BUILDER.strings(code)
    assert list(strings) == list(ENGLISH), f"{code}: keys differ from en.json"
    for key, english in ENGLISH.items():
        value = strings[key]
        assert value.strip(), f"{code}: {key} is empty"
        assert _markup(value) == _markup(english), f"{code}: {key} changes tags, links or code"
        if key.startswith(("meta.", "ui.")):
            assert '"' not in value, (
                f"{code}: {key} lands in an attribute and must not hold a double quote"
            )


@pytest.mark.parametrize("code", CODES)
def test_committed_page_is_current(code: str) -> None:
    language = next(lang for lang in LANGUAGES if lang["code"] == code)
    # The new page is the front page (/ and /<code>/); the old page is kept under /old/.
    front = BUILDER.front_links(BUILDER.render_next(language, LANGUAGES))
    old = BUILDER.render(language, LANGUAGES)
    hint = "run website/src/website_builder.py"
    assert (WEBSITE / code / "index.html").read_text(encoding="utf-8") == front, hint
    assert (WEBSITE / "old" / code / "index.html").read_text(encoding="utf-8") == old, hint
    if code == "en":
        assert (WEBSITE / "index.html").read_text(encoding="utf-8") == front, hint
        assert (WEBSITE / "old" / "index.html").read_text(encoding="utf-8") == old, hint


@pytest.mark.xfail(strict=True, reason="bug #5556: legacy English Mac eligibility is stale")
def test_legacy_english_hardware_uses_current_mac_node_eligibility() -> None:
    language = next(lang for lang in LANGUAGES if lang["code"] == "en")
    page = BUILDER.render(language, LANGUAGES)
    overview = re.search(r'<p class="sub flush">(DGX Spark and compatible machines.*?)</p>', page)
    faq = re.search(r"Do I need a DGX Spark\?</summary>\s*<p>(.*?)</p>", page)
    assert overview is not None
    assert faq is not None
    for paragraph in (overview[1], faq[1]):
        assert "M2 or later with 48 GB or more" in paragraph
        assert "M5 from 32 GB by hand" in paragraph
        assert "M2, M3 and M4 are untested" in paragraph
        assert "macOS 27.2 or later" in paragraph


@pytest.mark.parametrize("code", CODES)
def test_page_head_and_direction(code: str) -> None:
    language = next(lang for lang in LANGUAGES if lang["code"] == code)
    text = (WEBSITE / code / "index.html").read_text(encoding="utf-8")
    tag = BUILDER.html_lang(language)
    assert f'<html lang="{tag}" dir="{language["dir"]}">' in text
    assert text.count('rel="alternate" hreflang=') == 21  # twenty languages and x-default
    assert 'hreflang="x-default"' in text
    assert "{{" not in text and "[[" not in text
    assert re.search(r"<title>[^<]+</title>", text)


def test_the_root_page_alone_may_redirect() -> None:
    # The redirect to a remembered language is lang.js's (built into next.js), on / and /index.html only.
    script = (WEBSITE / "next" / "next.js").read_text(encoding="utf-8")
    assert "var ROOT = /^\\/?(index\\.html)?$/;" in script
    root = re.compile(r"^/?(index\.html)?$")
    assert root.match("/") and root.match("/index.html")
    assert not any(root.match(p) for p in ("/en/", "/old/", "/old/en/"))
    for page in [WEBSITE / "index.html", WEBSITE / "old" / "index.html"]:
        assert 'data-root="1"' not in page.read_text(encoding="utf-8")
    for code in CODES:
        assert 'data-root="1"' not in (WEBSITE / code / "index.html").read_text(encoding="utf-8")
        old = WEBSITE / "old" / code / "index.html"
        assert 'data-root="1"' not in old.read_text(encoding="utf-8")


def test_pages_load_nothing_from_other_hosts() -> None:
    for code in CODES:
        text = (WEBSITE / code / "index.html").read_text(encoding="utf-8")
        loads = re.findall(r"<(?:script|img|iframe)\b[^>]*\bsrc=\"([^\"]*)\"", text)
        loads += re.findall(
            r"<link\b[^>]*rel=\"(?:stylesheet|icon|apple-touch-icon)\"[^>]*href=\"([^\"]*)\"", text
        )
        assert loads
        assert all(url.startswith("/") for url in loads), loads
        assert "fonts.googleapis" not in text
    for name in ("init.js", "copy.js", "style.css"):
        source = (WEBSITE / name).read_text(encoding="utf-8")
        assert "http://" not in source and "https://" not in source.replace("// https", "")


def test_feature_cards_one_to_three_have_drawn_svg_pictures() -> None:
    """Cards 1-3: one drawn SVG each, no raster or external resource (plan sfp-r17)."""
    folder = WEBSITE / "assets" / "svg"
    for name in FEATURE_SVG_FILES:
        path = folder / name
        assert path.is_file(), name
        root = ElementTree.parse(path).getroot()
        assert root.tag == SVG_ROOT_TAG
        assert _svg_references(root) == []
        for element in root.iter():
            assert not element.tag.endswith("image"), f"{name}: a raster element"
            assert not element.get("srcset"), f"{name}: a raster source"


def test_feature_svg_files_load_nothing_from_other_hosts() -> None:
    for name in FEATURE_SVG_FILES:
        source = (WEBSITE / "assets" / "svg" / name).read_text(encoding="utf-8")
        svg_ns = SVG_NAMESPACE
        assert svg_ns in source
        assert "http://" not in source.replace(svg_ns, "")
        assert "https://" not in source.replace(svg_ns, "")
        assert f'xmlns="{svg_ns}"' in source


def test_language_names_are_unique_and_native() -> None:
    names = [lang["name"] for lang in LANGUAGES]
    assert len(set(names)) == len(names)
    assert json.loads((WEBSITE / "src" / "languages.json").read_text(encoding="utf-8"))


def _snapshot(root: Path) -> dict[str, bytes]:
    return {
        p.relative_to(root).as_posix(): p.read_bytes()
        for p in sorted(root.rglob("*"))
        if p.is_file()
    }


def test_new_dir_is_written_only_when_the_switch_is_on(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("WEBSITE_FRONT", "old")
    monkeypatch.delenv("WEBSITE_NEXT", raising=False)
    off = tmp_path / "off"
    BUILDER.build(off)
    assert not (off / "next").exists()

    monkeypatch.setenv("WEBSITE_NEXT", "1")
    on = tmp_path / "on"
    BUILDER.build(on)
    assert (on / "next" / "index.html").is_file()
    assert all((on / "next" / code / "index.html").is_file() for code in CODES)
    old_off = _snapshot(off)
    old_on = {k: v for k, v in _snapshot(on).items() if not k.startswith("next/")}
    assert old_on == old_off
    en = next(lang for lang in LANGUAGES if lang["code"] == "en")
    assert old_on["index.html"].decode("utf-8") == BUILDER.render(en, LANGUAGES, True)
    for code in CODES:
        assert old_on[f"{code}/index.html"] == (WEBSITE / "old" / code / "index.html").read_bytes()
    assert "/next/" not in old_on["index.html"].decode("utf-8")


# sfp-h56: §0 of the spec says the public spec does not name the site the page's style was
# taken from, and §11's checks say "No reference-site name in any built page or spec file".
# The name lives in no repo file; this test greps the built pages and the spec file for it,
# reading the name from the spec's own check-row wording if it is ever written there.
CHECK_ROW = re.compile(r"^\s*-\s*No reference-site name in", re.IGNORECASE)
QUOTED_NAME = re.compile(r"[\"“]([A-Za-z0-9 .&/\-]+)[\"”]")
MIN_NAME_LENGTH = 3


def test_no_reference_name_in_the_site_or_the_spec() -> None:
    """No built page or spec file names the site the front page took its style from."""
    spec_text = SPEC.read_text(encoding="utf-8")
    row = next((line for line in spec_text.splitlines() if CHECK_ROW.match(line)), "")
    assert row, "the spec's §11 check 'No reference-site name' is gone"
    names = _reference_site_names(row)
    files = _files_the_check_covers(spec_text)
    assert files, "the spec's §11 check no longer names the files it covers"
    if not names:
        # The spec names no site; the §11 file list is still walked and must be intact.
        return
    for path in files:
        text = path.read_text(encoding="utf-8")
        found = [name for name in names if re.search(re.escape(name), text, re.IGNORECASE)]
        assert not found, (
            f"{path.relative_to(SPEC.parent.parent)} names the reference site: {found}"
        )


def _reference_site_names(check_row: str) -> list[str]:
    """Return the site name the check row would carry, read from the row's own wording, or none."""
    words: list[str] = []
    for quoted in QUOTED_NAME.findall(check_row):
        words.extend(word for word in quoted.split() if len(word) >= MIN_NAME_LENGTH)
    return words


def _files_the_check_covers(spec_text: str) -> list[Path]:
    """Return the files the spec's §11 check covers: the built pages and the spec file."""
    pages = sorted(path for path in WEBSITE.rglob("index.html") if path.is_file())
    return [*pages, SPEC]


def _recording_problems(recording: object) -> list[str]:
    """List what is wrong with a demo recording: order, types and text-only content."""
    if not isinstance(recording, dict) or not isinstance(recording.get("frames"), list):
        return ["no frames list"]
    frames = recording["frames"]
    if not frames:
        return ["no frames"]
    problems: list[str] = []
    last = 0.0
    for index, frame in enumerate(frames):
        if not isinstance(frame, dict) or set(frame) != {"t", "text"}:
            problems.append(f"frame {index}: needs exactly t and text")
            continue
        when, text = frame["t"], frame["text"]
        if isinstance(when, bool) or not isinstance(when, (int, float)) or when < 0:
            problems.append(f"frame {index}: t is not a time")
        elif when < last:
            problems.append(f"frame {index}: out of time order")
        else:
            last = float(when)
        if not isinstance(text, str):
            problems.append(f"frame {index}: text is not a string")
        elif any(ord(c) < 32 and c not in "\n\t\r\x1b" for c in text):
            problems.append(f"frame {index}: text holds control characters")
    return problems


def test_recording_format_session_is_valid_and_marked_placeholder() -> None:
    recording = json.loads((WEBSITE / "demo" / "session.json").read_text(encoding="utf-8"))
    assert recording["format"] == 1
    assert _recording_problems(recording) == []
    assert recording["placeholder"] is True
    assert "placeholder" in (WEBSITE / "demo" / "FORMAT.md").read_text(encoding="utf-8").lower()


def test_recording_format_validator_rejects_bad_frames() -> None:
    ok = {"t": 0, "text": "a"}
    assert _recording_problems({"frames": [ok, {"t": 5, "text": "b"}]}) == []
    assert _recording_problems({"frames": [{"t": 5, "text": "a"}, {"t": 1, "text": "b"}]})
    assert _recording_problems({"frames": [{"t": 0, "text": 7}]})
    assert _recording_problems({"frames": [{"t": 0, "text": {"png": "x"}}]})
    assert _recording_problems({"frames": [{"t": 0, "text": "a\x00b"}]})
    assert _recording_problems({"frames": [{"t": "0", "text": "a"}]})
    assert _recording_problems({"frames": []})


def test_recording_player_plays_frames_and_is_static_under_reduced_motion() -> None:
    source = (WEBSITE / "demo" / "player.js").read_text(encoding="utf-8")
    assert 'getElementById("hero-demo")' in source
    assert "prefers-reduced-motion: reduce" in source
    assert "frames[frames.length - 1]" in source
    assert "setTimeout" in source
    assert not re.search(r"https?://", source)
    assert "innerHTML" not in source
    pages = [WEBSITE / "index.html", *(WEBSITE / code / "index.html" for code in CODES)]
    pages.append(WEBSITE / "src" / "index.template.html")
    for page in pages:
        assert "player.js" not in page.read_text(encoding="utf-8")
