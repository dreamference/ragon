"""The front page's "Ragon for companies" band: tiers, price, contact address, README, layout."""

from __future__ import annotations

import importlib.util
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
I18N = WEBSITE / "i18n" / "next" / "companies"
LANGUAGES = json.loads((WEBSITE / "src" / "languages.json").read_text(encoding="utf-8"))
CODES = [language["code"] for language in LANGUAGES]
ENGLISH = json.loads((I18N / "en.json").read_text(encoding="utf-8"))
SITE_LINK = "https://ragon.dreamference.ai/#companies"
TRACKER_LINK = "[public issue tracker](https://github.com/dreamference/ragon/issues)"


def _load(name: str, path: Path) -> Any:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


OVERLAP = _load("site_overlap_for_companies", ROOT / "tests" / "test_site_nav_overlap.py")
BUILDER = _load("builder_for_companies", WEBSITE / "src" / "website_builder.py")
chrome = OVERLAP.chrome
base = OVERLAP.base


def _band(code: str) -> str:
    page = (WEBSITE / code / "index.html").read_text(encoding="utf-8")
    start = page.index('<section id="companies">')
    return page[start : page.index("</section>", start)]


@pytest.mark.parametrize("code", CODES)
def test_every_language_has_the_band_strings(code: str) -> None:
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    assert list(strings) == list(ENGLISH)
    assert all(value.strip() for value in strings.values())
    assert re.search(r"2[^\d]?400", strings["companies.business_price"])
    assert re.search(r"15[^\d]?000", strings["companies.business_terms"])
    assert re.search(r"4[^\d]?800", strings["companies.enterprise_price"])
    assert re.search(r"50[^\d]?000", strings["companies.enterprise_terms"])
    assert "0.9.13" in strings["companies.available"]
    footer = json.loads((I18N.parent / "footer" / f"{code}.json").read_text(encoding="utf-8"))
    assert "Ragon" in strings["companies.title"] and "Ragon" in footer["footer.companies"]
    if code != "en":
        same = {k for k, v in strings.items() if v == ENGLISH[k]}
        assert not same, f"{code}: still English: {sorted(same)}"


@pytest.mark.parametrize("code", CODES)
def test_each_page_shows_the_address_as_link_and_text(code: str) -> None:
    band, address = _band(code), BUILDER.COMPANIES_EMAIL
    assert f'href="mailto:{address}"' in band
    assert f'<span class="companies-address" dir="ltr">{address}</span>' in band
    assert "<form" not in band and "<script" not in band
    page = (WEBSITE / code / "index.html").read_text(encoding="utf-8")
    assert '<a href="#companies">' in page
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    entry = f'<a class="top-btn top-plain" href="#companies">{strings["companies.page_menu"]}</a>'
    assert entry in page[: page.index("</header>")]
    for paper in ("support-terms", "data-processing", "licences", "lifecycle"):
        name = strings["companies.paper_" + paper.replace("-", "_")]
        assert f'<a href="https://dreamference.ai/legal/{paper}/" hreflang="en">{name}</a>' in band


def test_the_address_is_written_in_one_source_file() -> None:
    found = subprocess.run(
        ["git", "grep", "-lF", BUILDER.COMPANIES_EMAIL],
        cwd=ROOT,
        capture_output=True,
        text=True,
    ).stdout.split()
    sources = [
        path for path in found if not (path.startswith("website/") and path.endswith("index.html"))
    ]
    assert sources == ["website/src/website_builder.py"]
    builder = (WEBSITE / "src" / "website_builder.py").read_text(encoding="utf-8")
    assert builder.count(BUILDER.COMPANIES_EMAIL) == 1


def test_the_readme_and_the_sign_in_page_match_the_site() -> None:
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    start = readme.index("## Ragon for companies")
    part = readme[start : readme.index("\n## ", start + 1)]
    plain = part.replace(TRACKER_LINK, "public issue tracker")
    for key in (
        "title",
        "lead",
        "community_text",
        "business_price",
        "business_terms",
        "business_node",
        "business_text",
        "enterprise_price",
        "enterprise_terms",
        "enterprise_text",
        "available",
    ):
        text = ENGLISH[f"companies.{key}"]
        assert text in plain, key
    assert SITE_LINK in part
    # The band sits where the page has it: before the closing call to action.
    assert readme.index("\n## ", start + 1) == readme.index(
        "\n## Your code stays on your desk, and"
    )
    sign_in = (ROOT / "docs" / "nodes" / "enterprise-sign-in.md").read_text(encoding="utf-8")
    assert SITE_LINK in sign_in


MEASURE_JS = """(() => {
  const band = document.getElementById('companies');
  const wide = [...band.querySelectorAll('*')].filter((el) => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && (r.left < -0.5 || r.right > innerWidth + 0.5 || el.scrollWidth > el.clientWidth + 1
      && getComputedStyle(el).display !== 'inline');
  }).map((el) => el.className || el.tagName);
  const tops = [...band.querySelectorAll('.companies-tier')].map((el) => Math.round(el.getBoundingClientRect().top));
  const page = document.documentElement.scrollWidth - innerWidth;
  return { page, wide, rows: new Set(tops).size, tiers: tops.length };
})()"""


@pytest.mark.parametrize("width,rows", [(390, 3), (1440, 1)])
def test_the_band_fits_without_sideways_scroll_in_every_language(
    chrome: Any, base: str, width: int, rows: int
) -> None:
    problems = []
    for code in CODES:
        target, session = OVERLAP._open_session(chrome, f"{base}/{code}/", width)
        try:
            found = chrome.send(
                "Runtime.evaluate",
                {"expression": MEASURE_JS, "returnByValue": True},
                session=session,
            )["result"]["value"]
        finally:
            chrome.send("Target.closeTarget", {"targetId": target})
        if found["page"] > 0 or found["wide"] or found["rows"] != rows or found["tiers"] != 3:
            problems.append(f"{code}: {found}")
    assert not problems, "\n".join(problems)
