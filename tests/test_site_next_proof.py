"""Tests of the new front page's proof section: headline, egress sentence, number strip, and its sources."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

WEBSITE = Path(__file__).resolve().parent.parent / "website"
NEXT_SRC = WEBSITE / "src" / "next"
PROOF_SECTION = NEXT_SRC / "sections" / "proof.html"
PROOF_CSS = NEXT_SRC / "css" / "proof.css"
PROOF_STRINGS = WEBSITE / "i18n" / "next" / "proof" / "en.json"
PLACEHOLDER = re.compile(r"\{\{([^}]+)\}\}")
# Old-page files the proof section must never read or name.
OLD_PAGE_FILES = ("index.template.html", "style.css", "init.js", "copy.js", "i18n/en.json")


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


def _strings() -> dict[str, str]:
    return json.loads(PROOF_STRINGS.read_text(encoding="utf-8"))


def _rendered_english_page() -> str:
    return BUILDER.render_next(LANGUAGES[0], LANGUAGES)


def test_proof_section_carries_the_section_id() -> None:
    assert '<section id="proof"' in PROOF_SECTION.read_text(encoding="utf-8")


def test_proof_headline_is_the_brief_headline() -> None:
    assert _strings()["proof.headline"] == "Your code stays on your desk."
    assert "Your code stays on your desk." in _rendered_english_page()


def test_proof_summary_names_the_egress_check_in_one_sentence() -> None:
    summary = _strings()["proof.summary"]
    assert "audit egress" in summary
    assert summary.count(".") == 1
    assert "\n" not in summary


def test_proof_summary_carries_no_raw_command_output() -> None:
    section = PROOF_SECTION.read_text(encoding="utf-8")
    assert "<pre" not in section and "<code" not in section
    for value in _strings().values():
        assert not value.startswith("$ "), value
        assert "{" not in value and "}" not in value, value


def test_proof_number_strip_has_three_cells_in_order() -> None:
    section = PROOF_SECTION.read_text(encoding="utf-8")
    assert section.count('<li class="proof-cell">') == 3
    strings = _strings()
    assert [strings[f"proof.stat{n}.value"] for n in (1, 2, 3)] == ["0", "262K", "$0"]
    assert strings["proof.stat1.label"] == "phone-home connections"
    assert strings["proof.stat2.label"] == "tokens of context"
    assert strings["proof.stat3.label"] == "per token"


def test_proof_number_strip_renders_with_its_figures() -> None:
    page = _rendered_english_page()
    start = page.index('<section id="proof"')
    end = page.index("</section>", start)
    block = page[start:end]
    assert block.count('class="proof-cell"') == 3
    for figure in ("0", "262K", "$0"):
        assert f'<span class="proof-value">{figure}</span>' in block, figure
    assert "audit egress" in _strings()["proof.summary"]


def test_proof_placeholders_are_all_proof_keys_and_all_used() -> None:
    section = PROOF_SECTION.read_text(encoding="utf-8")
    used = set(PLACEHOLDER.findall(section))
    assert used, "the section fills no strings"
    assert all(key.startswith("proof.") for key in used), used
    assert used == set(_strings())


def test_proof_strings_only_have_proof_keys() -> None:
    keys = _strings()
    assert keys
    assert all(key.startswith("proof.") for key in keys)


def test_proof_sources_read_no_old_page_file() -> None:
    texts = [
        PROOF_SECTION.read_text(encoding="utf-8"),
        PROOF_CSS.read_text(encoding="utf-8"),
        PROOF_STRINGS.read_text(encoding="utf-8"),
    ]
    for name in OLD_PAGE_FILES:
        assert all(name not in text for text in texts), name


def test_proof_stylesheet_is_in_the_built_next_css() -> None:
    css = BUILDER.concat_files(NEXT_SRC / "css", ".css")
    assert ".proof-strip" in css
    assert "grid-template-columns: repeat(3" in css


def test_proof_builds_in_every_language(tmp_path: Path) -> None:
    BUILDER.build_next(tmp_path)
    english = (tmp_path / "next" / "index.html").read_text(encoding="utf-8")
    assert "Your code stays on your desk." in english
    for language in LANGUAGES:
        page = tmp_path / "next" / language["code"] / "index.html"
        assert '<section id="proof"' in page.read_text(encoding="utf-8"), language["code"]


def test_proof_rendered_page_leaves_no_placeholder_unfilled() -> None:
    page = _rendered_english_page()
    assert "{{proof." not in page
