"""Tests of the new front page's proof section: headline, egress sentence, number strip, and its sources."""

from __future__ import annotations

import base64
import hashlib
import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

import pytest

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
    assert strings["proof.stat2.label"] == "tokens of context at most"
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


README = WEBSITE.parent / "README.md"
README_FIGURE_ROW = "| **0** | **262K** | **$0** |"


def _readme_figure_cells() -> list[str]:
    readme = README.read_text(encoding="utf-8")
    assert README_FIGURE_ROW in readme
    return [cell.strip().strip("*") for cell in README_FIGURE_ROW.strip("|").split("|")]


def test_readme_figures_row_holds_the_strip_values() -> None:
    strip = [_strings()[f"proof.stat{n}.value"] for n in (1, 2, 3)]
    assert sorted(strip) == sorted(_readme_figure_cells()) == ["$0", "0", "262K"]


def test_readme_figures_labels_name_the_same_facts() -> None:
    readme = README.read_text(encoding="utf-8")
    strings = _strings()
    assert strings["proof.stat1.label"] in readme
    assert strings["proof.stat2.label"] in readme
    assert strings["proof.stat3.label"] in readme


def test_readme_figures_context_is_262k_tokens() -> None:
    readme = README.read_text(encoding="utf-8")
    assert README_FIGURE_ROW in readme and "tokens of context" in readme
    assert "262K" in _strings()["proof.stat2.value"]


def test_readme_figures_egress_check_is_audit_egress() -> None:
    readme = README.read_text(encoding="utf-8")
    assert "ragon-admin audit egress" in readme
    assert "audit egress" in _strings()["proof.summary"]


MODEL_REGISTRY = WEBSITE.parent / "dreamference" / "hardware" / "model_matrix_registry.py"
FACTS = WEBSITE.parent / "docs" / "facts.json"
GIGABYTES = re.compile(r"(\d+(?:[.,]\d+)*)[\s\u00a0-]*(?:GB|GiB|gigabytes)\b", re.IGNORECASE)
WEIGHTS_WORDS = re.compile(r"\bweights?\b|\bdownload|\bmodel \(", re.IGNORECASE)


def _weights_gigabytes() -> str:
    """Return the weights' size the default model's registry entry gives, e.g. ``20``."""
    stated = re.findall(
        r"\(~(\d+) GB of weights against", MODEL_REGISTRY.read_text(encoding="utf-8")
    )
    assert len(stated) == 1, "the registry gives the default model's weights once"
    return stated[0]


def _wrong_weights_sizes(text: str, gigabytes: str) -> list[str]:
    """Return the sentences and table rows that give the weights, or an approximate size, wrongly."""
    wrong = []
    for block in re.split(r"\n\s*\n|\n(?=\s*[|\-*#])", text):
        for sentence in re.split(r"(?<=[.!?])\s+", " ".join(block.split())):
            stated = GIGABYTES.findall(sentence) if WEIGHTS_WORDS.search(sentence) else []
            stated += re.findall(r"~\s*(\d+(?:\.\d+)?)\s*GB", sentence)
            if any(size != gigabytes for size in stated):
                wrong.append(sentence)
    return wrong


def test_readme_figures_download_size_agrees_with_its_evidence() -> None:
    gigabytes = _weights_gigabytes()
    facts = json.loads(FACTS.read_text(encoding="utf-8"))["facts"]
    fact = next(fact for fact in facts if fact["id"] == "weights_size")
    assert fact["value"] == f"{gigabytes} GB"
    assert WEBSITE.parent / fact["evidence"] == MODEL_REGISTRY
    assert _wrong_weights_sizes(README.read_text(encoding="utf-8"), gigabytes) == []
    stated = {size for value in _strings().values() for size in GIGABYTES.findall(value)}
    assert stated <= {gigabytes}


@pytest.mark.parametrize(
    "claim",
    [
        "Model weights are 99 GB.",
        "The weights take 99GB of disk.",
        "It downloads 21.5 GiB on first use.",
        "It downloads the model (~99 GB).",
        "| Weights | 99 GB |",
        "About 20 GB of weights, or 99 GB\nof weights unpacked.",
    ],
)
def test_readme_figures_refuse_another_weights_size(claim: str) -> None:
    readme = README.read_text(encoding="utf-8")
    assert _wrong_weights_sizes(f"{readme}\n\n{claim}\n", _weights_gigabytes())


def test_readme_figures_accept_the_weights_size_of_the_registry() -> None:
    gigabytes = _weights_gigabytes()
    claim = f"About {gigabytes} GB of weights. A DGX Spark has 128 GB of memory."
    assert _wrong_weights_sizes(claim, gigabytes) == []


COMPARISON_SECTION = NEXT_SRC / "sections" / "comparison.html"
COMPARISON_CSS = NEXT_SRC / "css" / "comparison.css"
COMPARISON_STRINGS = WEBSITE / "i18n" / "next" / "comparison" / "en.json"
COMPARISON_PRODUCTS = ("Ragon", "Ollama", "LM Studio", "llama.cpp")
COMPARISON_CELLS = {
    "licence": ("AGPL-3.0-or-later", "MIT", "not stated (app licence not established)", "MIT"),
    "where": (
        "on your machine",
        "locally or in the cloud",
        "natively local",
        "locally and in the cloud",
    ),
    "phone_home": ("0, verified by audit egress", "not stated", "not stated", "not stated"),
}
COMPARISON_RATING_WORDS = (
    "better",
    "best",
    "worse",
    "worst",
    "faster",
    "slower",
    "★",
    "☆",
    "stars",
)


def _comparison_strings() -> dict[str, str]:
    pending = NEXT_SRC / "pending" / "comparison.json"
    return json.loads(COMPARISON_STRINGS.read_text(encoding="utf-8")) | json.loads(
        pending.read_text(encoding="utf-8")
    )


def _comparison_block() -> str:
    page = _rendered_english_page()
    start = page.index('<section id="comparison"')
    return page[start : page.index("</section>", start)]


def test_comparison_section_carries_the_section_id() -> None:
    section = COMPARISON_SECTION.read_text(encoding="utf-8")
    assert section.lstrip().startswith('<section id="comparison"')
    assert _comparison_strings()["comparison.headline"] == "How it compares"


def test_comparison_table_has_the_four_product_columns_in_order() -> None:
    section = COMPARISON_SECTION.read_text(encoding="utf-8")
    header = re.search(r"<thead>(.*?)</thead>", section, re.S)
    assert header is not None
    names = re.findall(r'<th scope="col">([^<]*)</th>', header.group(1))
    assert names[0] == "", "the corner cell is empty"
    assert names[1:] == list(COMPARISON_PRODUCTS)


def test_comparison_cells_are_the_spec_section_five_cells() -> None:
    strings = _comparison_strings()
    products = ("ragon", "ollama", "lmstudio", "llamacpp")
    for row, cells in COMPARISON_CELLS.items():
        assert strings[f"comparison.row.{row}"]
        for product, cell in zip(products, cells, strict=True):
            assert strings[f"comparison.{product}.{row}"] == cell, (row, product)


def test_comparison_rows_are_the_three_spec_rows_in_order() -> None:
    section = COMPARISON_SECTION.read_text(encoding="utf-8")
    labels = re.findall(r'<th scope="row">\{\{([^}]+)\}\}</th>', section)
    strings = _comparison_strings()
    assert [strings[key] for key in labels] == [
        "Licence",
        "Where it runs",
        "Phone-home connections",
    ]


def test_comparison_cells_carry_no_ratings_or_comparatives() -> None:
    values = " ".join(_comparison_strings().values()).lower()
    for word in COMPARISON_RATING_WORDS:
        assert word not in values, word
    assert "better than" not in values


def test_comparison_unsourced_cells_say_not_stated() -> None:
    strings = _comparison_strings()
    assert strings["comparison.ollama.phone_home"] == "not stated"
    assert strings["comparison.lmstudio.phone_home"] == "not stated"
    assert strings["comparison.llamacpp.phone_home"] == "not stated"
    assert strings["comparison.lmstudio.licence"].startswith("not stated")


def test_comparison_placeholders_are_all_comparison_keys_and_all_used() -> None:
    section = COMPARISON_SECTION.read_text(encoding="utf-8")
    used = set(PLACEHOLDER.findall(section))
    assert used, "the section fills no strings"
    assert all(key.startswith("comparison.") for key in used), used
    assert used == set(_comparison_strings())


def test_comparison_strings_only_have_comparison_keys() -> None:
    keys = _comparison_strings()
    assert keys
    assert all(key.startswith("comparison.") for key in keys)


def test_comparison_sources_read_no_old_page_file() -> None:
    for path in (COMPARISON_SECTION, COMPARISON_CSS, COMPARISON_STRINGS):
        text = path.read_text(encoding="utf-8")
        for name in OLD_PAGE_FILES:
            assert name not in text, (path.name, name)


COMPARISON_SOURCE_URLS = (
    "github.com/ollama/ollama",
    "ollama.com",
    "github.com/ggml-org/llama.cpp",
    "lmstudio.ai",
)


def _comparison_source_block() -> str:
    section = COMPARISON_SECTION.read_text(encoding="utf-8")
    start = section.index('<div class="comparison-sources"')
    return section[start:]


def test_comparison_sources_sit_under_the_table() -> None:
    section = COMPARISON_SECTION.read_text(encoding="utf-8")
    assert section.index("</table>") < section.index('<div class="comparison-sources"')
    assert section.rstrip().endswith("</section>")


def test_comparison_sources_are_the_spec_section_five_urls() -> None:
    hrefs = re.findall(r'href="https://([^"]+)"', _comparison_source_block())
    assert sorted(hrefs) == sorted(COMPARISON_SOURCE_URLS)


def test_comparison_sources_link_text_is_the_url() -> None:
    links = re.findall(r'<a href="https://([^"]+)">([^<]+)</a>', _comparison_source_block())
    assert len(links) == len(COMPARISON_SOURCE_URLS)
    strings = json.loads(COMPARISON_STRINGS.read_text(encoding="utf-8"))
    for href, text in links:
        key = PLACEHOLDER.fullmatch(text)
        shown = strings[key.group(1)] if key else text
        assert href == shown, (href, text)


def test_comparison_sources_name_no_other_domain() -> None:
    block = _comparison_source_block()
    domains = set(re.findall(r"\b(?:[\w-]+\.)+(?:com|org|ai|io|net|dev)\b", block))
    assert domains == {"github.com", "ollama.com", "lmstudio.ai"}, domains
    assert "http://" not in block


def test_comparison_sources_wording_is_the_spec_wording() -> None:
    strings = _comparison_strings()
    assert strings["comparison.sources.heading"] == "Sources"
    assert strings["comparison.sources.ollama_licence"] == "MIT licence"
    assert strings["comparison.sources.ollama_wording"] == "homepage wording"
    assert strings["comparison.sources.llamacpp_licence"] == "MIT licence"
    assert strings["comparison.sources.llamacpp_wording"] == "README wording"
    assert strings["comparison.sources.lmstudio_wording"].startswith(
        'homepage wording "Natively local"'
    )


def test_comparison_stylesheet_is_in_the_built_next_css() -> None:
    builder = BUILDER
    assert "comparison-table" in builder.concat_files(NEXT_SRC / "css", ".css")


def test_comparison_builds_in_every_language(tmp_path: Path) -> None:
    written = BUILDER.build_next(tmp_path)
    assert written
    for language in LANGUAGES:
        page = BUILDER.render_next(language, LANGUAGES)
        assert '<section id="comparison"' in page


def test_comparison_rendered_page_fills_the_table_with_the_cells() -> None:
    block = _comparison_block()
    assert "{{" not in block
    assert block.count("<td>") == 3 * 4
    for cell in (
        "AGPL-3.0-or-later",
        "on your machine",
        "0, verified by audit egress",
        "not stated (app licence not established)",
    ):
        assert f"<td>{cell}</td>" in block, cell


def test_readme_maker_plates_embed_the_official_files() -> None:
    """The README shows the site's twelve marks, in the site's order, each file byte for byte."""
    marks = json.loads((WEBSITE / "src" / "brand-assets.json").read_text(encoding="utf-8"))["marks"]
    by_file = {mark["file"]: mark for mark in marks if mark.get("file")}
    site = (WEBSITE / "en" / "index.html").read_text(encoding="utf-8")
    strip = site.split('id="hero-machines"')[1].split("</section>")[0]
    shown = [by_file[src] for src in re.findall(r'src="/([^"]+)"', strip)]
    assert len(shown) == 12
    readme = README.read_text(encoding="utf-8")
    plates = re.findall(r"images/readme/plate-([a-z]+)\.svg", readme)
    assert plates == [mark["id"] for mark in shown]
    for mark in shown:
        plate = WEBSITE.parent / "images" / "readme" / f"plate-{mark['id']}.svg"
        data = plate.read_text(encoding="utf-8").split(";base64,")[1].split('"')[0]
        assert base64.b64decode(data) == (WEBSITE / mark["file"]).read_bytes(), mark["id"]
        assert hashlib.sha256(base64.b64decode(data)).hexdigest() == mark["sha256"], mark["id"]


def _package_licence() -> str:
    setup = (WEBSITE.parent / "setup.py").read_text(encoding="utf-8")
    (licence,) = re.findall(r'^\s*license="([^"]+)",$', setup, re.M)
    return licence


def test_every_stated_licence_is_the_one_of_the_package() -> None:
    """Where a version of the licence is stated it is the package's, "or later" included (#2924)."""
    licence = _package_licence()
    wrong = []
    for path in sorted((WEBSITE / "i18n").rglob("*.json")):
        for key, text in json.loads(path.read_text(encoding="utf-8")).items():
            if key == "comparison.ragon.licence" and text != licence:
                wrong.append(f"{path.relative_to(WEBSITE)} {key}: {text}")
            elif key in ("companies.page_trust_licence", "companies.page_a_free"):
                if licence not in text:
                    wrong.append(f"{path.relative_to(WEBSITE)} {key}")
            elif key in ("footer.trademark", "footer.p02") and f"GNU {licence}" not in text:
                wrong.append(f"{path.relative_to(WEBSITE)} {key}")
    short = re.compile(r"AGPL-3\.0(?!-or-later)|AGPL v3")
    pages = [WEBSITE.parent / "README.md", *WEBSITE.rglob("*.html")]
    wrong += [
        str(page.relative_to(WEBSITE.parent))
        for page in pages
        if short.search(page.read_text(encoding="utf-8"))
    ]
    assert not wrong, wrong
