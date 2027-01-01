"""Tests for the website fit-check section (specs/DREAMFERENCE_FIT_CARD.md §6.5 and §9)."""

from __future__ import annotations

import html
import importlib.util
import json
import re
import sys
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest
from site_browser import site_browser

REPO_ROOT = Path(__file__).resolve().parent.parent
WEBSITE = REPO_ROOT / "website"
FIT_TABLE = REPO_ROOT / "release" / "fit-table.json"
FIT_I18N_DIR = WEBSITE / "i18n" / "next" / "fc"
FIT_CMD_UNIX = (
    "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh"
)
FIT_CMD_WINDOWS = "irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 | iex"
FAMILY_LABELS = {
    "nvidia-gb10": "NVIDIA DGX Spark",
    "apple-m5": "Apple M5",
    "apple-silicon": "Apple M2, M3 and M4",
    "amd-gfx1151": "AMD Ryzen AI Max+ 395",
}
DATE_RE = re.compile(r"\d{4}-\d{2}-\d{2}")
FC_KEY_RE = re.compile(r"\bfc\.[a-z0-9_]+(?:\.[a-z0-9_]+)*(?!\.)\b")
HARDWARE_PROBE_RE = re.compile(
    r"deviceMemory|hardwareConcurrency|WEBGL_debug_renderer_info|UNMASKED_RENDERER_WEBGL|navigator\.gpu"
)


def _load_builder_module() -> ModuleType:
    """Load ``website/src/website_builder.py`` as a module."""
    spec = importlib.util.spec_from_file_location(
        "website_builder_fit", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _fit_section(page_html: str) -> str:
    """Extract the ``#fit`` section HTML from a rendered page."""
    match = re.search(r'<section\b[^>]*\bid="fit"[^>]*>.*?</section>', page_html, re.DOTALL)
    assert match is not None, 'rendered page has no <section id="fit">'
    return match.group(0)


def _tbody_rows(section_html: str) -> list[str]:
    """Return each ``<tr>...</tr>`` inside ``<tbody>`` of the fit table."""
    tbody = re.search(r"<tbody\b[^>]*>(.*?)</tbody>", section_html, re.DOTALL)
    assert tbody is not None, "fit section has no <tbody>"
    return re.findall(r"<tr\b[^>]*>.*?</tr>", tbody.group(1), re.DOTALL)


def _format_num(value: int | float) -> str:
    """Format a table number without locale thousands separators."""
    return str(int(value)) if isinstance(value, float) and value.is_integer() else str(value)


def _add_dates(found: set[str], obj: Any, keys: tuple[str, ...]) -> None:
    """Collect YYYY-MM-DD substrings from string fields of ``obj``."""
    if not isinstance(obj, dict):
        return
    for key in keys:
        value = obj.get(key)
        if isinstance(value, str):
            found.update(DATE_RE.findall(value))


def _row_dates(row: dict[str, Any]) -> list[str]:
    """Return sorted unique YYYY-MM-DD dates referenced by a table row."""
    found: set[str] = set()
    _add_dates(found, row, ("source",))
    for cell_name in ("read_tps", "write_tps", "first_token_2k_s", "conversations"):
        _add_dates(found, row.get(cell_name), ("source", "base"))
    _add_dates(found, row.get("compare"), ("date", "source"))
    return sorted(found)


def test_every_fc_key_exists_in_every_language_file() -> None:
    """Spec §9: every ``fc.*`` key exists in every language file."""
    module = _load_builder_module()
    builder = module.WebsiteBuilder
    codes = [lang["code"] for lang in builder.languages()]
    assert len(codes) == 20

    en_fit = json.loads((FIT_I18N_DIR / "en.json").read_text(encoding="utf-8"))
    expected_keys = set(en_fit.keys())
    assert expected_keys and all(key.startswith("fc.") for key in expected_keys)
    assert "fc.lead" not in expected_keys and "fc.cmd.availability" not in expected_keys

    table = json.loads(FIT_TABLE.read_text(encoding="utf-8"))
    for row in table["rows"]:
        if "compare" in row:
            expected_keys.add(row["compare"]["key"])

    for script_rel in ("scripts/fit/fit.sh", "scripts/fit/fit.ps1"):
        script_path = REPO_ROOT / script_rel
        if script_path.is_file():
            expected_keys.update(FC_KEY_RE.findall(script_path.read_text(encoding="utf-8")))

    partial = WEBSITE / "src" / "next" / "sections" / "fit.html"
    assert partial.is_file(), "website/src/next/sections/fit.html is missing"
    expected_keys.update(FC_KEY_RE.findall(partial.read_text(encoding="utf-8")))

    for code in codes:
        lang_path = FIT_I18N_DIR / f"{code}.json"
        assert lang_path.is_file(), f"missing {lang_path}"
        lang_fit = json.loads(lang_path.read_text(encoding="utf-8"))
        assert "fc.lead" not in lang_fit and "fc.cmd.availability" not in lang_fit, code
        missing_file = sorted(expected_keys - set(lang_fit.keys()))
        assert not missing_file, f"{code}: missing fc.* keys in fit/{code}.json: {missing_file}"
        merged = builder.next_strings(code)
        for key in sorted(expected_keys):
            assert key in merged and merged[key].strip(), f"{code}: empty or missing {key}"


def _assert_row_rendered(
    code: str, row: dict[str, Any], tr_html: str, strings: dict[str, str]
) -> None:
    """Assert one row of ``fit-table.json`` rendered completely in ``tr_html``."""
    tr_text = html.unescape(tr_html)
    family_label = FAMILY_LABELS.get(row["family"], row["family"])
    assert family_label in tr_text, f"{code}: missing family {family_label}"
    assert f"{row['memory_gb']} GB" in tr_text, f"{code}: missing memory {row['memory_gb']}"
    assert strings[f"fc.tier.{row['tier']}"] in tr_text, f"{code}: missing tier label"

    for field in ("read_tps", "write_tps", "conversations"):
        if row["tier"] == "client":
            assert "—" in tr_text, f"{code}: client row should render em-dash"
        elif field in row:
            cell = row[field]
            assert _format_num(cell["value"]) in tr_text, f"{code}: missing {field} value"
            marker = strings["fc.measured" if cell["kind"] == "M" else "fc.estimated"]
            assert marker in tr_text, f"{code}: missing {field} kind marker"
            if field == "conversations" and "default_without_paging" in cell:
                default_label = (
                    f"{cell['default_without_paging']}</span> {strings['fc.by_default']}"
                )
                assert default_label in tr_text
                assert strings["fc.with_paging"] in tr_text
        else:
            assert strings["fc.not_measured"] in tr_text, f"{code}: missing not_measured"

    for date_str in _row_dates(row):
        assert date_str in tr_text, f"{code}: missing source date {date_str}"

    if "compare" in row:
        assert strings[row["compare"]["key"]] in tr_text, f"{code}: missing compare text"


def _assert_heading_order(page_html: str, route: Path) -> None:
    """Assert headings start at ``<h1>`` and never skip a heading level."""
    levels = [int(level) for level in re.findall(r"<h([1-6])\b", page_html)]
    assert levels and levels[0] == 1, (
        f"{route}: expected first heading to be <h1>, got {levels[:3]}"
    )
    prev = levels[0]
    for level in levels[1:]:
        assert level <= prev + 1, f"{route}: heading order jumped from h{prev} to h{level}"
        prev = level


def test_mac_fit_families_name_supported_chips_and_keep_m1_as_a_client() -> None:
    """Keep the M2, M3 and M4 node label and the M1 client boundary in sync with the fit table."""
    module = _load_builder_module()
    assert module.FIT_FAMILY_NAMES["apple-silicon"] == FAMILY_LABELS["apple-silicon"]

    table = json.loads(FIT_TABLE.read_text(encoding="utf-8"))
    families = {family["id"]: family for family in table["families"]}
    assert families["apple-m1"]["engine"] is False
    mac = families["apple-silicon"]
    assert mac["engine"] is True and mac["min_memory_gb"] == 48
    for chip in ("M2", "M3", "M4"):
        assert re.search(mac["match"]["cpu_brand_re"], f"Apple {chip}")


def test_fit_builder_and_section(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Render the commands and accessible fit table without the removed heading block or notice."""
    module = _load_builder_module()
    release = tmp_path / "release.txt"
    release.write_text("v0.9.9.2\n", encoding="utf-8")
    monkeypatch.setattr(module, "RELEASE_FILE", release)
    builder = module.WebsiteBuilder
    languages = builder.languages()
    assert len(languages) == 20

    table = json.loads(FIT_TABLE.read_text(encoding="utf-8"))
    rows = [  # a machine with no recorded figure is not shown
        r
        for r in table["rows"]
        if r["tier"] == "client" or any(k in r for k in ("read_tps", "write_tps", "conversations"))
    ]
    assert rows

    builder.build_front(tmp_path)
    english = builder.next_strings("en")
    assert "fc.lead" not in english and "fc.cmd.availability" not in english

    routes = [(Path(lang["code"]) / "index.html", lang["code"]) for lang in languages]
    routes.append((Path("index.html"), "en"))
    for route, code in routes:
        strings = builder.next_strings(code)
        page_html = (tmp_path / route).read_text(encoding="utf-8")
        assert page_html.count('id="fit"') == 1, route
        _assert_heading_order(page_html, route)
        section = _fit_section(page_html)
        assert section == _fit_section((WEBSITE / route).read_text(encoding="utf-8"))
        assert "<header" not in section and "<h2" not in section, code
        unescaped_section = html.unescape(section)
        visible_text = html.unescape(re.sub(r"<[^>]+>", " ", section))

        assert strings["fc.heading"] not in visible_text, code
        assert "New in 0.9.10: one row per chip family" not in unescaped_section, code
        assert "These commands work once the latest published release" not in unescaped_section, (
            code
        )
        assert f'<table class="fit-table" aria-label="{strings["fc.heading"]}">' in (
            unescaped_section
        ), code
        assert FIT_CMD_UNIX in unescaped_section and FIT_CMD_WINDOWS in unescaped_section, code

        tr_list = _tbody_rows(section)
        assert len(tr_list) == len(rows), f"{code}: expected {len(rows)} rows, got {len(tr_list)}"
        for row, tr_html in zip(rows, tr_list, strict=True):
            _assert_row_rendered(code, row, tr_html, strings)


def test_fit_command_lines_each_have_copy_button_matching_command(tmp_path: Path) -> None:
    """Each check-command line carries a keyboard-usable copy button whose copied text equals the command."""
    module = _load_builder_module()
    builder = module.WebsiteBuilder
    languages = builder.languages()
    builder.build_front(tmp_path)

    button_re = re.compile(
        r'<button\s+type="button"\s+class="copy"\s+'
        r'aria-label="([^"]+)"\s+data-done="([^"]+)"\s+data-copy="([^"]+)">([^<]+)</button>'
    )
    code_re = re.compile(r"<code>([^<]+)</code>")

    routes = [(Path(lang["code"]) / "index.html", lang["code"]) for lang in languages]
    routes.append((Path("index.html"), "en"))
    for route, code in routes:
        strings = builder.next_strings(code)
        section = _fit_section((tmp_path / route).read_text(encoding="utf-8"))
        cmd_lines = re.findall(r'<div class="fit-cmd">.*?</div>', section, re.DOTALL)
        assert len(cmd_lines) == 2, f"{code}: expected 2 fit-cmd lines, got {len(cmd_lines)}"

        aria_labels: list[str] = []
        expected_pairs = (
            ("fc.cmd.unix_label", FIT_CMD_UNIX),
            ("fc.cmd.windows_label", FIT_CMD_WINDOWS),
        )
        for line_html, (label_key, expected_cmd) in zip(cmd_lines, expected_pairs, strict=True):
            code_match = code_re.search(line_html)
            assert code_match is not None, f"{code}: missing <code> in fit-cmd"
            assert html.unescape(code_match.group(1)) == expected_cmd, code

            btn_match = button_re.search(line_html)
            assert btn_match is not None, f"{code}: missing button.copy in {line_html}"
            aria_label, data_done, data_copy, btn_text = (
                html.unescape(group) for group in btn_match.groups()
            )
            os_label = strings[label_key]
            assert data_copy == expected_cmd, (
                f"{code}: copied text {data_copy!r} != {expected_cmd!r}"
            )
            assert os_label not in data_copy, f"{code}: label leaked into copied command"
            assert data_done == strings["fc.cmd.copied"], code
            assert btn_text == strings["fc.cmd.copy"], code
            assert aria_label == f"{strings['fc.cmd.copy']}: {os_label}", code
            aria_labels.append(aria_label)

        assert len(set(aria_labels)) == 2, (
            f"{code}: copy buttons must have distinct accessible names"
        )


def _probe_copy_buttons_on_page(chrome: Any, url: str) -> dict[str, list[str]]:
    """Open ``url`` in ``chrome``, click each ``#fit`` copy button, and return copied and shown texts."""
    target = chrome.send("Target.createTarget", {"url": "about:blank"})["targetId"]
    session = chrome.send("Target.attachToTarget", {"targetId": target, "flatten": True})[
        "sessionId"
    ]
    try:
        chrome.send("Page.enable", session=session)
        chrome.send("Page.navigate", {"url": url}, session=session)
        chrome.wait_event(session, lambda e: e.get("method") == "Page.loadEventFired", 30)
        expression = """(async () => {
          const copied = [];
          Object.defineProperty(navigator, 'clipboard', {
            configurable: true,
            value: { writeText: (t) => { copied.push(t); return Promise.resolve(); } }
          });
          const btns = [...document.querySelectorAll('#fit .fit-cmd button.copy')];
          const texts = [];
          for (const b of btns) {
            b.click();
            await Promise.resolve();
            texts.push(b.textContent);
          }
          return { copied, texts };
        })()"""
        result = chrome.send(
            "Runtime.evaluate",
            {"awaitPromise": True, "returnByValue": True, "expression": expression},
            session=session,
        )
        return result["result"]["value"]
    finally:
        chrome.send("Target.closeTarget", {"targetId": target})


def test_fit_copy_buttons_copy_exact_command_in_browser() -> None:
    """Clicking each fit copy button in headless Chrome writes that line's exact command and shows Copied."""
    spec = importlib.util.spec_from_file_location(
        "site_quality_fit", REPO_ROOT / "scripts" / "site_quality.py"
    )
    assert spec is not None and spec.loader is not None
    sq = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = sq
    spec.loader.exec_module(sq)
    binary = site_browser()

    chrome = sq.Chrome(binary, True)
    try:
        with sq.served(str(WEBSITE)) as base_url:
            for path, expected_done in (("en/", "Copied"), ("ar/", "تم النسخ")):
                probe = _probe_copy_buttons_on_page(chrome, base_url + path)
                assert probe["copied"] == [FIT_CMD_UNIX, FIT_CMD_WINDOWS], path
                assert probe["texts"] == [expected_done, expected_done], path
    finally:
        chrome.close()


def test_the_published_script_and_style_are_what_the_source_builds(tmp_path: Path) -> None:
    """A change made only in the built file is lost with the next build (#5810)."""
    _load_builder_module().WebsiteBuilder.build_front(tmp_path)
    for name in ("next.js", "next.css"):
        built = (tmp_path / "next" / name).read_text(encoding="utf-8")
        published = (WEBSITE / "next" / name).read_text(encoding="utf-8")
        assert built == published, "run website/src/website_builder.py"


def test_no_script_reads_visitor_machine(tmp_path: Path) -> None:
    """Spec §6.5: no script on the page reads the visitor's machine."""
    module = _load_builder_module()
    module.WebsiteBuilder.build_next(tmp_path)
    partial = (WEBSITE / "src" / "next" / "sections" / "fit.html").read_text(encoding="utf-8")
    assert "<script" not in partial.lower()
    js = (tmp_path / "next" / "next.js").read_text(encoding="utf-8")
    page = (tmp_path / "next" / "en" / "index.html").read_text(encoding="utf-8")
    assert not HARDWARE_PROBE_RE.search(js)
    assert not HARDWARE_PROBE_RE.search(page)


def test_stand_in_fit_table_renders_measured_estimated_unknown_and_client(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Spec §8 & §9: stand-in table verifies dynamic rendering of M, E, unknown and client rows."""
    module = _load_builder_module()
    stand_in = tmp_path / "fit-table.json"
    stand_in.write_text(
        json.dumps(
            {
                "schema": 1,
                "release": "0.9.10",
                "rules": {
                    "nominal_sizes_gb": [32, 64, 128],
                    "below_fraction": 0.85,
                    "tiers": [
                        {"min_gb": 128, "tier": "full"},
                        {"min_gb": 64, "tier": "entry"},
                        {"min_gb": 0, "tier": "client"},
                    ],
                    "disk_needed_gb": 44,
                },
                "families": [
                    {"id": "custom-chip", "match": {"os": "linux"}, "engine": True},
                    {
                        "id": "legacy-chip",
                        "match": {"os": "macos"},
                        "engine": False,
                        "reason": "chip_generation",
                    },
                ],
                "rows": [
                    {
                        "family": "custom-chip",
                        "memory_gb": 128,
                        "os": "linux",
                        "tier": "full",
                        "read_tps": {"value": 1234, "kind": "M", "source": "2026-12-01-a.md"},
                        "conversations": {
                            "value": 9,
                            "kind": "E",
                            "from": "server_plan",
                            "base": "2026-12-01-a.md",
                        },
                    },
                    {
                        "family": "legacy-chip",
                        "memory_gb": 64,
                        "os": "macos",
                        "tier": "client",
                        "reason": "chip_generation",
                        "source": "2026-12-02-b.md",
                    },
                ],
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr(module, "FIT_TABLE_FILE", stand_in)
    languages = module.WebsiteBuilder.languages()
    en = next(lang for lang in languages if lang["code"] == "en")
    rendered = html.unescape(module.WebsiteBuilder.render_next(en, languages))
    rows = _tbody_rows(_fit_section(rendered))
    assert len(rows) == 2
    assert "custom-chip" in rows[0] and "1234" in rows[0]
    assert "measured" in rows[0] and "estimated" in rows[0]
    assert "not measured yet" in rows[0]
    assert "2026-12-01" in rows[0]
    assert "legacy-chip" in rows[1] and "Client only" in rows[1] and "2026-12-02" in rows[1]


def test_home_fit_section_says_the_commands_only_check_and_links_the_install_page(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The fit commands install nothing; the section says so and points at the install page."""
    module = _load_builder_module()
    release = tmp_path / "release.txt"
    release.write_text("v0.9.9.2\n", encoding="utf-8")
    monkeypatch.setattr(module, "RELEASE_FILE", release)
    module.WebsiteBuilder.build_front(tmp_path)
    for lang in module.WebsiteBuilder.languages():
        code = lang["code"]
        note = module.WebsiteBuilder.next_strings(code)["fc.cmd.install_note"]
        section = html.unescape(_fit_section((tmp_path / code / "index.html").read_text("utf-8")))
        assert note in section, code
        tail = section[section.index(note) :]
        assert section.index(FIT_CMD_UNIX) < section.index(note), code
        assert 'href="/docs/get-started/installation/"' in tail.split("</p>")[0], code
