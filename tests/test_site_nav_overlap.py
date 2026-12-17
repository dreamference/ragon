"""Rendered header overlap, clipping, theme, RTL mirroring, and long-label collapse checks across all 20 languages."""

from __future__ import annotations

import importlib.util
import json
import sys
from collections.abc import Iterator
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
LANGUAGES_FILE = WEBSITE / "src" / "languages.json"
WIDTHS = (360, 390, 768, 1024, 1280, 1366, 1440, 1536, 1920, 2560)
THEMES = ("light", "dark")

MEASURE_HEADER_JS = r"""
(() => {
  const header = document.querySelector('#top, header.top');
  if (!header) return { error: 'no header.top' };
  const visible = (el) => {
    if (!el) return false;
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || parseFloat(s.opacity) === 0) return false;
    if (el.checkVisibility && !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const hr = header.getBoundingClientRect();
  const candidates = [];
  const logo = header.querySelector('.top-logo');
  if (logo) candidates.push({ id: 'logo', kind: 'logo', el: logo });
  const toggle = header.querySelector('.top-menu-toggle');
  if (toggle) candidates.push({ id: 'menu-toggle', kind: 'toggle', el: toggle });
  const nav = header.querySelector('.top-nav');
  if (nav && visible(nav)) {
    for (const child of nav.children) {
      if (child.tagName === 'DETAILS') {
        const sum = child.querySelector(':scope > summary');
        const isLang = child.classList.contains('top-langmenu');
        const label = sum ? sum.textContent.trim().replace(/\s+/g, ' ') : '';
        const kind = isLang ? 'lang' : 'menu';
        candidates.push({ id: `${kind}(${label})`, kind, el: sum || child });
      } else if (child.classList.contains('top-theme')) {
        candidates.push({ id: 'theme', kind: 'theme', el: child });
      } else if (child.classList.contains('top-star')) {
        const label = child.textContent.trim().replace(/\s+/g, ' ');
        candidates.push({ id: `star(${label})`, kind: 'star', el: child });
      } else {
        const label = child.textContent.trim().replace(/\s+/g, ' ');
        candidates.push({ id: `link(${label})`, kind: 'link', el: child });
      }
    }
  }
  const items = [];
  for (const c of candidates) {
    if (!visible(c.el)) continue;
    const r = c.el.getBoundingClientRect();
    const s = getComputedStyle(c.el);
    const range = document.createRange();
    range.selectNodeContents(c.el);
    const textRect = range.getBoundingClientRect();
    const clippedInternal = c.el.scrollWidth > c.el.clientWidth + 1 || c.el.scrollHeight > c.el.clientHeight + 2;
    const wrapped = s.whiteSpace !== 'nowrap' && textRect.height > 26;
    items.push({
      id: c.id, kind: c.kind, left: r.left, right: r.right, top: r.top, bottom: r.bottom,
      width: r.width, height: r.height, clippedInternal, wrapped
    });
  }
  const EPS = 0.5;
  const overlaps = [];
  for (let i = 0; i < items.length; i++) {
    for (let j = i + 1; j < items.length; j++) {
      const a = items[i], b = items[j];
      const ox = Math.min(a.right, b.right) - Math.max(a.left, b.left);
      const oy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
      if (ox > EPS && oy > EPS) overlaps.push(`${a.id}<->${b.id}(${ox.toFixed(1)}px)`);
    }
  }
  const clipped = [];
  for (const it of items) {
    const reasons = [];
    if (it.left < hr.left - EPS) reasons.push('left-out');
    if (it.right > hr.right + EPS) reasons.push('right-out');
    if (it.top < hr.top - EPS) reasons.push('top-out');
    if (it.bottom > hr.bottom + EPS) reasons.push('bottom-out');
    if (it.left < -EPS || it.right > innerWidth + EPS) reasons.push('viewport-out');
    if (it.clippedInternal) reasons.push('internal-clip');
    if (it.wrapped) reasons.push('wrapped');
    if (reasons.length) clipped.push(`${it.id}:${reasons.join(',')}`);
  }
  const rowCenters = [];
  for (const it of items) {
    const cy = (it.top + it.bottom) / 2;
    if (!rowCenters.some((y) => Math.abs(y - cy) <= 10)) rowCenters.push(cy);
  }
  const navOverflow = Boolean(nav && visible(nav) && nav.scrollWidth > nav.clientWidth + 1);
  return {
    dir: document.documentElement.dir || getComputedStyle(document.body).direction,
    compact: visible(toggle),
    rows: rowCenters.length,
    headerOverflow: navOverflow || hr.left < -EPS || hr.right > innerWidth + EPS,
    items,
    overlaps,
    clipped,
  };
})()
"""

SETTLE_JS = "new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))"


def _quality() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "site_quality_overlap", ROOT / "scripts" / "site_quality.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def chrome() -> Iterator[Any]:
    sq = _quality()
    binary = sq.find_chrome(None)
    if binary is None:
        pytest.skip("no Chrome")
    instance = sq.started_chrome(binary, True)
    try:
        yield instance
    finally:
        instance.close()


@pytest.fixture(scope="module")
def base() -> Iterator[str]:
    with _quality().served(str(WEBSITE)) as address:
        yield address


def _open_session(chrome: Any, url: str, width: int = 1440) -> tuple[str, str]:
    target = chrome.send("Target.createTarget", {"url": "about:blank"})["targetId"]
    session = chrome.send("Target.attachToTarget", {"targetId": target, "flatten": True})[
        "sessionId"
    ]
    chrome.send("Page.enable", session=session)
    chrome.send("Runtime.enable", session=session)
    chrome.send(
        "Emulation.setDeviceMetricsOverride",
        {"width": width, "height": 900, "deviceScaleFactor": 1, "mobile": width < 600},
        session=session,
    )
    chrome.send("Page.navigate", {"url": url}, session=session)
    chrome.wait_event(session, lambda e: e.get("method") == "Page.loadEventFired", 30)
    chrome.send(
        "Runtime.evaluate",
        {"expression": "document.fonts.ready", "awaitPromise": True},
        session=session,
    )
    return target, session


def _measure_at(chrome: Any, session: str, width: int, theme: str) -> dict[str, Any]:
    theme_expr = (
        "document.documentElement.setAttribute('data-theme', 'dark')"
        if theme == "dark"
        else "document.documentElement.removeAttribute('data-theme')"
    )
    chrome.send("Runtime.evaluate", {"expression": theme_expr}, session=session)
    chrome.send(
        "Emulation.setDeviceMetricsOverride",
        {"width": width, "height": 900, "deviceScaleFactor": 1, "mobile": width < 600},
        session=session,
    )
    chrome.send(
        "Runtime.evaluate",
        {"expression": SETTLE_JS, "awaitPromise": True},
        session=session,
    )
    res = chrome.send(
        "Runtime.evaluate",
        {"expression": MEASURE_HEADER_JS, "returnByValue": True},
        session=session,
    )
    return dict(res["result"]["value"])


def _check_direction_order(probe: dict[str, Any], label: str) -> list[str]:
    by_kind = {item["kind"]: item for item in probe["items"]}
    rtl = probe["dir"] == "rtl"
    problems: list[str] = []
    if probe["compact"]:
        logo, toggle = by_kind.get("logo"), by_kind.get("toggle")
        if not logo or not toggle:
            return [f"{label}: missing logo or toggle in compact mode"]
        if rtl and not (logo["left"] > toggle["right"] - 0.5):
            problems.append(f"{label}: RTL compact logo not to the right of toggle")
        if not rtl and not (logo["right"] <= toggle["left"] + 0.5):
            problems.append(f"{label}: LTR compact logo not to the left of toggle")
        return problems
    logo, lang = by_kind.get("logo"), by_kind.get("lang")
    theme, star = by_kind.get("theme"), by_kind.get("star")
    if not (logo and lang and theme and star):
        return [f"{label}: missing bar controls in expanded mode"]
    if rtl and not (logo["left"] > lang["left"] > theme["left"] > star["left"]):
        problems.append(f"{label}: RTL expanded bar order not mirrored")
    if not rtl and not (logo["left"] < lang["left"] < theme["left"] < star["left"]):
        problems.append(f"{label}: LTR expanded bar order broken")
    return problems


def _check_probe(probe: dict[str, Any], label: str, width: int) -> list[str]:
    failures: list[str] = []
    if probe["overlaps"]:
        failures.append(f"{label} overlap: {probe['overlaps']}")
    if probe["clipped"]:
        failures.append(f"{label} clipped: {probe['clipped']}")
    if probe["rows"] != 1:
        failures.append(f"{label} rows={probe['rows']}")
    if probe["headerOverflow"]:
        failures.append(f"{label} header horizontal overflow")
    if width >= 1280 and probe["compact"]:
        failures.append(f"{label} unexpectedly collapsed at desktop width")
    failures.extend(_check_direction_order(probe, label))
    return failures


def _measure_language(chrome: Any, base: str, lang: dict[str, Any]) -> list[str]:
    code = lang["code"]
    target, session = _open_session(chrome, f"{base}{code}/")
    failures: list[str] = []
    try:
        for theme in THEMES:
            for width in WIDTHS:
                probe = _measure_at(chrome, session, width, theme)
                failures.extend(_check_probe(probe, f"{code}@{width}({theme})", width))
    finally:
        chrome.send("Target.closeTarget", {"targetId": target})
    return failures


def test_every_language_header_has_zero_overlaps_across_widths_and_themes(
    chrome: Any, base: str
) -> None:
    languages = json.loads(LANGUAGES_FILE.read_text(encoding="utf-8"))
    assert len(languages) == 20
    failures: list[str] = []
    for lang in languages:
        failures.extend(_measure_language(chrome, base, lang))
    assert not failures, "\n".join(failures)


def test_a_longer_translation_collapses_cleanly_without_overlap(chrome: Any, base: str) -> None:
    target, session = _open_session(chrome, f"{base}ru/", width=1440)
    try:
        before = _measure_at(chrome, session, 1440, "light")
        assert not before["compact"] and len(before["items"]) == 10
        chrome.send(
            "Runtime.evaluate",
            {
                "expression": (
                    "document.querySelector('.top-nav > .top-menu > summary').textContent = "
                    "'Расширенные возможности локального развёртывания и управления';"
                )
            },
            session=session,
        )
        after = _measure_at(chrome, session, 1440, "light")
        assert after["compact"], "extra-long translation did not collapse to compact menu"
        assert after["overlaps"] == [] and after["clipped"] == []
    finally:
        chrome.send("Target.closeTarget", {"targetId": target})
