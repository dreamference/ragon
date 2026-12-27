"""The "Ragon for companies" band and page: tiers, price, contact address, feature table, README, layout."""

from __future__ import annotations

import html
import importlib.util
import json
import os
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
    assert "[[companies_month]]" in strings["companies.business_price"]
    assert "[[companies_price]]" in strings["companies.business_terms"]
    assert "[[companies_nodes]]" in strings["companies.business_terms"]
    assert "[[companies_enterprise_month]]" in strings["companies.enterprise_price"]
    assert "[[companies_enterprise_price]]" in strings["companies.enterprise_terms"]
    # The prices and the node count are written once, in the builder; no string repeats them.
    assert not [
        k for k, v in strings.items() if re.search(r"(?:5|10|60|120)[,. \u00a0]?000|\b40\b", v)
    ]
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
    assert f'<a href="{BUILDER.WebsiteBuilder.companies_path(code)}">' in page
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    path = BUILDER.WebsiteBuilder.companies_path(code)
    entry = f'<a class="top-btn top-plain" href="{path}">{strings["companies.page_menu"]}</a>'
    assert entry in page[: page.index("</header>")]
    full = (WEBSITE / code / "companies" / "index.html").read_text(encoding="utf-8")
    for paper in ("support-terms", "data-processing", "licences", "lifecycle"):
        name = strings["companies.paper_" + paper.replace("-", "_")]
        link = f'<a href="https://dreamference.ai/legal/{paper}/" hreflang="en">{name}</a>'
        assert link in band and link in full
    # ragon-admin exists on Linux nodes only; a Windows node audits with ragon itself.
    for key, command in (
        ("page_trust_audit", "ragon-admin"),
        ("page_trust_audit_windows", "ragon"),
    ):
        assert (
            f'<p>{strings["companies." + key]}</p>\n<code class="cp-code" dir="ltr">{command} audit egress</code>'
            in full
        )
    assert "Windows" not in strings["companies.page_trust_audit"]
    for amount in ("5", "60", "10", "120"):
        assert re.search(rf"(?<!\d){amount}[,.\u00a0]000(?!\d)", band), amount
    assert re.search(r"(?<![\d,.\u00a0])40(?![,.]?\d)", band)
    for gone in ("600", "1.200", "2.400", "4.800", "15.000", "25.000", "2.000", "24.000", "50.000"):
        pattern = gone.replace(".", "[,.\u00a0]")
        assert not re.search(rf"(?<![\d,.\u00a0]){pattern}(?!\d)", band), gone


@pytest.mark.parametrize("code", CODES)
def test_the_footer_links_the_company_papers_index(code: str) -> None:
    strings = json.loads((I18N.parent / "footer" / f"{code}.json").read_text(encoding="utf-8"))
    label = strings["footer.legal"]
    for directory in (WEBSITE / code, WEBSITE / code / "companies"):
        page = (directory / "index.html").read_text(encoding="utf-8")
        footer = page[page.index('<footer id="footer">') : page.index("</footer>")]
        product = footer.split(f'<h2>{strings["footer.product"]}</h2>', 1)[1].split("</ul>", 1)[0]
        install = strings["footer.product_install"]
        assert f'<a href="/docs/get-started/installation/">{install}</a>' in product
        legal = footer.split(f"<h2>{label}</h2>", 1)[1].split("</ul>", 1)[0]
        assert f'<li><a href="https://dreamference.ai/legal/" hreflang="en">{label}</a></li>' in legal


_SKIPPED_DIRS = {".git", ".venv", "node_modules", "target", "__pycache__"}


def _files_naming(needle: str, root: Path) -> list[str]:
    """Repository-relative paths of the files under root that contain needle.

    In a git checkout this asks git (tracked files only); in a tree without .git
    (a git-archive export) it walks the directory, so the answer is the same.
    """
    inside = subprocess.run(
        ["git", "rev-parse", "--is-inside-work-tree"], cwd=root, capture_output=True, text=True
    )
    if inside.returncode == 0 and inside.stdout.strip() == "true":
        return subprocess.run(
            ["git", "grep", "-lF", needle], cwd=root, capture_output=True, text=True
        ).stdout.split()
    raw = needle.encode("utf-8")
    found = []
    for folder, names, files in os.walk(root):
        names[:] = [name for name in names if name not in _SKIPPED_DIRS]
        for name in files:
            path = Path(folder) / name
            if path.is_file() and not path.is_symlink() and raw in path.read_bytes():
                found.append(path.relative_to(root).as_posix())
    return sorted(found)


def test_the_address_is_written_in_one_source_file() -> None:
    found = _files_naming(BUILDER.COMPANIES_EMAIL, ROOT)
    sources = [
        path for path in found if not (path.startswith("website/") and path.endswith("index.html"))
    ]
    assert sources == ["website/src/website_builder.py"]
    builder = (WEBSITE / "src" / "website_builder.py").read_text(encoding="utf-8")
    assert builder.count(BUILDER.COMPANIES_EMAIL) == 1


def test_the_address_search_works_in_a_tree_without_git(tmp_path: Path) -> None:
    (tmp_path / "website" / "src").mkdir(parents=True)
    (tmp_path / "website" / "src" / "b.py").write_text("x = 'a@b.c'\n", encoding="utf-8")
    (tmp_path / "website" / "index.html").write_text("a@b.c", encoding="utf-8")
    (tmp_path / "other.txt").write_text("nothing", encoding="utf-8")
    (tmp_path / ".venv").mkdir()
    (tmp_path / ".venv" / "x.py").write_text("a@b.c", encoding="utf-8")
    assert _files_naming("a@b.c", tmp_path) == ["website/index.html", "website/src/b.py"]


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
        "business_includes",
        "business_text",
        "business_video",
        "enterprise_price",
        "enterprise_terms",
        "enterprise_text",
        "available",
    ):
        text = ENGLISH[f"companies.{key}"]
        for name, amount in (
            ("month", BUILDER.COMPANIES_MONTH_USD),
            ("price", BUILDER.COMPANIES_PRICE_USD),
            ("enterprise_month", BUILDER.COMPANIES_ENTERPRISE_MONTH_USD),
            ("enterprise_price", BUILDER.COMPANIES_ENTERPRISE_PRICE_USD),
            ("nodes", BUILDER.COMPANIES_NODES),
        ):
            text = text.replace(f"[[companies_{name}]]", f"{amount:,}")
        assert text in plain, key
    assert SITE_LINK in part
    # The band sits where the page has it: before the closing call to action.
    assert readme.index("\n## ", start + 1) == readme.index(
        "\n## Your code stays on your desk, and"
    )
    assert "https://ragon.dreamference.ai/en/companies/" in part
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


FEATURES = json.loads((WEBSITE / "src" / "company_features.json").read_text(encoding="utf-8"))
ROWS = [row for group in FEATURES["groups"] for row in group["rows"]]
# The milestone of each row's issue in dreamference/ragon-tracker, read on 2026-12-24.
MILESTONES = {
    2232: "0.9.13",
    2233: "0.9.13",
    2242: "0.9.13",
    2237: "0.9.14",
    2244: "0.9.14",
    2246: "0.9.14",
    2238: "0.9.15",
    2250: "0.9.15",
    2258: "0.9.15",
    2251: "0.9.16",
    2265: "0.9.16",
    2272: "1.0",
}


def _page(code: str) -> str:
    return (WEBSITE / code / "companies" / "index.html").read_text(encoding="utf-8")


def test_each_planned_row_states_its_issues_milestone() -> None:
    planned = {row["issue"]: row["release"] for row in ROWS if "issue" in row}
    assert planned == MILESTONES
    assert len([row for row in ROWS if "issue" in row]) == len(MILESTONES)


@pytest.mark.skipif(
    not os.environ.get("RAGON_TRACKER_CHECK"),
    reason="set RAGON_TRACKER_CHECK=1 and GH_TOKEN to compare with the tracker's milestones now",
)
def test_the_rows_match_the_tracker_now() -> None:
    differ = []
    for row in ROWS:
        if "issue" not in row:
            continue
        found = subprocess.run(
            [
                "gh",
                "issue",
                "view",
                str(row["issue"]),
                "-R",
                "dreamference/ragon-tracker",
                "--json",
                "milestone",
                "-q",
                ".milestone.title",
            ],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        if found != row["release"]:
            differ.append(f"#{row['issue']}: page {row['release']}, tracker {found}")
    assert not differ, "\n".join(differ)


def test_the_support_releases_are_the_band_and_long_term_ones() -> None:
    releases = {row["id"]: row.get("release") for row in ROWS}
    for key in ("email", "video", "notices", "custom"):
        assert releases[key] in ENGLISH["companies.available"]
    assert releases["lts"] == "1.0"


@pytest.mark.parametrize("code", CODES)
def test_the_page_is_complete_in_every_language(code: str) -> None:
    page, builder = _page(code), BUILDER.WebsiteBuilder
    assert "{{" not in page and "[[" not in page
    for anchor in (
        "plans",
        "features",
        "replies",
        "deployment",
        "sizing",
        "trust",
        "procurement",
        "lifecycle",
    ):
        assert f'id="{anchor}"' in page
    for row in ROWS:
        cells = page[page.index(f'data-feature="{row["id"]}"') :].split("</tr>", 1)[0]
        assert cells.count("<td>") == 3
        if "release" in row:
            assert f'data-release="{row["release"]}"' in cells
            assert f"<bdi>{row['release']}</bdi>" in cells
        else:
            assert "data-release" not in cells
    assert f"mailto:{BUILDER.COMPANIES_EMAIL}" in page
    for amount in ("5.000", "60.000", "10.000", "120.000"):
        assert re.search(amount.replace(".", "[,.\u00a0]"), page), amount
    home = f"/{code}/"
    assert f'href="{home}#install"' in page
    assert f'href="{builder.privacy_path(code)}"' in page
    assert f"{BUILDER.SITE_URL}{builder.companies_path(code)}" in page
    assert f'href="{builder.companies_path("de")}"' in page
    assert f'href="{builder.companies_path(code)}"' in (WEBSITE / code / "index.html").read_text(
        encoding="utf-8"
    )
    alternates = re.findall(r'<link rel="alternate" hreflang="[^"]+" href="([^"]+)">', page)
    expected = [BUILDER.SITE_URL + builder.companies_path(other) for other in CODES]
    assert sorted(alternates) == sorted(
        [*expected, BUILDER.SITE_URL + builder.companies_path("en")]
    )


@pytest.mark.parametrize("code", CODES)
def test_each_language_states_the_ruled_long_term_support_lengths(code: str) -> None:
    # Tracker #2272: 15 months for each line, a new line every 12 months, 3 months of overlap.
    path = WEBSITE / "i18n" / "next" / "companies" / f"{code}.json"
    strings = json.loads(path.read_text(encoding="utf-8"))
    assert "15" in strings["companies.page_f_lts"]
    for months in ("15", "12", "3"):
        assert re.search(rf"(?<![0-9.]){months}(?![0-9])", strings["companies.page_life_lts_text"])
    assert strings["companies.page_f_lts"] in html.unescape(_page(code))


def test_the_sizing_table_leads_with_one_dgx_spark_row() -> None:
    sizing = _page("en").split('id="sizing"', 1)[1].split("</table>", 1)[0]
    rows = sizing.split("<tbody>", 1)[1]
    assert rows.count("DGX Spark") == 1
    assert rows.index("NVIDIA DGX Spark (GB10)") < rows.index("Apple")


@pytest.mark.parametrize("code", CODES)
def test_business_and_enterprise_include_a_video_call_for_serious_problems(code: str) -> None:
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    card = f"<p>{html.escape(strings['companies.business_video'], quote=False)}</p>"
    page = _page(code)
    for text in (_band(code), page):
        assert card in html.unescape(text) or card in text
    row = page[page.index('data-feature="video"') :].split("</tr>", 1)[0]
    assert row.count("<svg") == 2 and row.count(f'aria-label="{strings["companies.page_no"]}"') == 1
    assert strings["companies.page_q_serious"] in html.unescape(page)
    assert strings["companies.page_a_serious"] in html.unescape(page)


@pytest.mark.parametrize("code", CODES)
def test_the_business_card_lists_what_the_support_terms_promise(code: str) -> None:
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    line = strings["companies.business_includes"]
    assert "15" in line
    if code == "en":
        assert line.startswith("Signed support agreement, security notices, ")
    if code != "en":
        assert line != ENGLISH["companies.business_includes"]
    card = f"<p>{strings['companies.business_node']}</p>\n<p>{line}</p>"
    for text in (_band(code), _page(code)):
        assert card in text or card in html.unescape(text)


def test_the_certification_sentence_claims_no_standard() -> None:
    assert BUILDER.CERTIFICATION_NAME == ""
    assert ENGLISH["companies.page_certification"] == "A third-party certification is under way."
    page = _page("en")
    assert ENGLISH["companies.page_certification"] in page
    assert not re.search(r"ISO ?27001|SOC ?2|certified", page)


def test_the_front_page_does_not_scroll_sideways_at_390_px_in_any_language(
    chrome: Any, base: str
) -> None:
    measure = """(() => {
      const wide = [...document.querySelectorAll('body *')].filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.right > 390.5 && !el.closest('.cp-code, pre, [data-scroll]');
      }).map((el) => (el.className && String(el.className)) || el.tagName);
      return { page: document.documentElement.scrollWidth - 390, wide: wide.slice(0, 6) };
    })()"""
    problems = []
    for code in CODES:
        target, session = OVERLAP._open_session(chrome, f"{base}/{code}/", 390)
        try:
            found = chrome.send(
                "Runtime.evaluate",
                {"expression": measure, "returnByValue": True},
                session=session,
            )["result"]["value"]
        finally:
            chrome.send("Target.closeTarget", {"targetId": target})
        if found["page"] > 0:
            problems.append(f"{code}: {found}")
    assert not problems, "\n".join(problems)


@pytest.mark.parametrize("width", [390, 1440])
def test_the_page_fits_without_sideways_scroll_in_every_language(
    chrome: Any, base: str, width: int
) -> None:
    measure = """(() => {
      const main = document.getElementById('companies-page');
      main.querySelectorAll('details').forEach((d) => d.open = true);
      const wide = [...main.querySelectorAll('*')].filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && !el.closest('.cp-code') && (r.left < -0.5 || r.right > innerWidth + 0.5);
      }).map((el) => el.className || el.tagName);
      return { page: document.documentElement.scrollWidth - innerWidth, wide: wide.slice(0, 5) };
    })()"""
    problems = []
    for code in CODES:
        target, session = OVERLAP._open_session(chrome, f"{base}/{code}/companies/", width)
        try:
            found = chrome.send(
                "Runtime.evaluate",
                {"expression": measure, "returnByValue": True},
                session=session,
            )["result"]["value"]
        finally:
            chrome.send("Target.closeTarget", {"targetId": target})
        if found["page"] > 0 or found["wide"]:
            problems.append(f"{code}: {found}")
    assert not problems, "\n".join(problems)


@pytest.mark.parametrize("width", [390, 1440])
def test_the_reply_tables_break_no_word_in_any_language(chrome: Any, base: str, width: int) -> None:
    measure = """(() => {
      const broken = [];
      for (const cell of document.querySelectorAll('.cp-replies th, .cp-replies td, .cp-levels th')) {
        if (cell.closest('thead') && getComputedStyle(cell.closest('thead')).position === 'absolute') continue;
        for (const node of cell.childNodes) {
          if (node.nodeType !== 3) continue;
          for (const found of node.data.matchAll(/[^\\s\\-\\u2010\\u3000-\\u9fff\\uff00-\\uffef]+/g)) {
            const range = document.createRange();
            range.setStart(node, found.index);
            range.setEnd(node, found.index + found[0].length);
            const tops = new Set([...range.getClientRects()].map((r) => Math.round(r.top / 8)));
            if (tops.size > 1) broken.push(found[0]);
          }
        }
      }
      return broken;
    })()"""
    problems = []
    for code in CODES:
        target, session = OVERLAP._open_session(chrome, f"{base}/{code}/companies/", width)
        try:
            found = chrome.send(
                "Runtime.evaluate",
                {"expression": measure, "returnByValue": True},
                session=session,
            )["result"]["value"]
        finally:
            chrome.send("Target.closeTarget", {"targetId": target})
        if found:
            problems.append(f"{code}: {found}")
    assert not problems, "\n".join(problems)


@pytest.mark.parametrize("code", CODES)
def test_the_offer_sentence_heads_the_band_and_the_page(code: str) -> None:
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    assert "[[companies_month]]" in strings["companies.offer"]
    for html_text, tag in ((_band(code), "h2"), (_page(code), "h1")):
        heading = re.search(rf"<{tag}[^>]*>([^<]*)</{tag}>", html_text)
        assert heading is not None
        amount = re.search(r"5[,. \u00a0]?000", html.unescape(heading.group(1)))
        assert amount is not None, f"{code}: no price in the {tag}"
        assert 'class="companies-label"' in html_text[: heading.start()]


# The word for "four" (the digit in Japanese) as each language writes it in four business hours.
FOUR = {
    "ar": "أربع",
    "bn": "চার",
    "de": "vier",
    "en": "four",
    "es": "cuatro",
    "fr": "quatre",
    "ha": "huɗu",
    "hi": "चार",
    "id": "empat",
    "ja": "4営業時間",
    "mr": "चार",
    "pcm": "four",
    "pt": "quatro",
    "ru": "четыр",
    "sw": "nne",
    "te": "నాలుగు",
    "tr": "dört",
    "ur": "چار",
    "vi": "bốn",
    "zh": "四个",
}


@pytest.mark.parametrize("code", CODES)
def test_the_business_card_states_four_business_hours(code: str) -> None:
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    assert FOUR[code] in strings["companies.business_text"]
    band = html.unescape(_band(code))
    assert html.unescape(strings["companies.business_text"]) in band


@pytest.mark.parametrize("code", CODES)
def test_first_reply_times_are_stated_per_plan(code: str) -> None:
    strings = json.loads((I18N / f"{code}.json").read_text(encoding="utf-8"))
    page = html.unescape(_page(code))
    start = page.index('<table class="cp-replies">')
    table = page[start : page.index("</table>", start)]
    four = strings["companies.page_four_hours"]
    one = strings["companies.page_one_hour"]
    cell = r'<td data-label="[^"<]+">([^<]*)</td>'
    rows = re.findall(rf'<tr><th scope="row">([^<]*)</th>{cell}{cell}</tr>', table)
    assert rows == [
        (strings["companies.business"], four, four),
        (strings["companies.enterprise"], one, four),
    ]
