"""Rendered quality check of the documentation site (``/docs/``), a sibling of ``site_quality.py``.

For the docs landing page, one guide with code and one reference page with a table, at 1440x900 and 390x844, in
the dark and the light colour scheme, it checks in headless Chrome:

- stylesheet: the theme's stylesheets loaded and applied (the page colours are the design tokens' for the scheme);
- overflow: the page does not scroll sideways;
- layout: at the desktop size the navigation sidebar and the table of contents are laid out (visible, inside the
  viewport, not overlapping the article); at the phone size the navigation toggle and the article are visible;
- code: every code block is styled (monospace font, a background that differs from the page's, padded);
- table: every table of the reference page is styled (cells with a border or padding) and fits its column;
- search: the search box exists and answers a query with at least one result;
- console: no console error, no uncaught exception, no failed request.

TARGET is a built site directory that has a ``docs/`` folder (served on a free port, stopped by pid) or the public
URL of the site root. One full-page screenshot per page, size and scheme goes into ``--out``. Prints one line per
failed rule; exits 1 when a rule fails, 2 when it cannot run.

    python scripts/docs_quality.py _site --out docs-quality
    python scripts/docs_quality.py https://ragon.dreamference.ai/
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import importlib.util
import sys
import time
from pathlib import Path
from typing import Any, Final

_SPEC = importlib.util.spec_from_file_location(
    "site_quality", Path(__file__).with_name("site_quality.py")
)
assert _SPEC is not None and _SPEC.loader is not None
SQ = importlib.util.module_from_spec(_SPEC)
sys.modules["site_quality"] = SQ
_SPEC.loader.exec_module(SQ)

PAGES: Final[tuple[tuple[str, str], ...]] = (
    ("landing", "/docs/"),
    ("guide", "/docs/get-started/installation/"),
    ("reference", "/docs/reference/admin/"),
)
SCHEMES: Final[tuple[str, ...]] = ("dark", "light")
SEARCH_QUERY: Final[str] = "install"
SEARCH_WAIT_S: Final[float] = 8.0
SLACK: Final[float] = 1.0

DARK_JS = """(() => {
  const input = document.querySelector('input[name="__palette"][data-md-color-scheme="slate"]');
  if (!input) return false;
  input.checked = true;
  input.dispatchEvent(new Event("change", { bubbles: true }));
  return true;
})()"""

PROBE_JS: Final[str] = r"""
(() => {
  const vis = (el) => { if (!el) return false; const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.display !== 'none' && s.visibility !== 'hidden'; };
  const box = (el) => { const r = el.getBoundingClientRect(); return {x: r.left, y: r.top, w: r.width, h: r.height, r: r.right}; };
  const bg = (el) => { for (let n = el; n; n = n.parentElement) { const c = getComputedStyle(n).backgroundColor;
    const m = c.match(/[\d.]+/g) || []; if (m.length >= 3 && (m.length < 4 || +m[3] > 0.5)) return c; } return 'rgb(255, 255, 255)'; };
  const doc = document.documentElement;
  const tokenBg = (() => { const p = document.createElement('span'); p.style.color = getComputedStyle(document.body).getPropertyValue('--color-bg').trim() || 'transparent';
    document.body.appendChild(p); const c = getComputedStyle(p).color; p.remove(); return c; })();
  const article = document.querySelector('article, .md-content__inner');
  const side = document.querySelector('.guide-rail'), toc = document.querySelector('.md-sidebar--secondary');
  const sheets = [...document.styleSheets].map((s) => { try { return s.cssRules.length; } catch (e) { return -1; } });
  const codes = [...document.querySelectorAll('.md-content pre')].filter(vis).map((pre) => { const s = getComputedStyle(pre), c = pre.querySelector('code');
    return {font: getComputedStyle(c || pre).fontFamily, bg: bg(pre), pageBg: bg(article || document.body), pad: parseFloat(getComputedStyle(c || pre).paddingLeft) + parseFloat(getComputedStyle(c || pre).paddingTop) + parseFloat(s.paddingLeft), border: s.borderTopWidth,
      fits: pre.getBoundingClientRect().right <= (article ? article.getBoundingClientRect().right : innerWidth) + 1 }; });
  const tables = [...document.querySelectorAll('.md-content table')].filter(vis).map((t) => { const td = t.querySelector('td, th'), s = getComputedStyle(td);
    const wrap = t.closest('.md-typeset__scrollwrap, .md-typeset__table') || t; const a = article ? article.getBoundingClientRect() : {right: innerWidth};
    return {pad: parseFloat(s.paddingLeft), border: (parseFloat(getComputedStyle(t).borderTopWidth) || parseFloat(s.borderBottomWidth)) + 'px', fits: wrap.getBoundingClientRect().right <= a.right + 1}; });
  const search = document.querySelector('input[data-md-component=search-query], .md-search__input');
  return {
    sheets, bodyBg: getComputedStyle(document.body).backgroundColor, tokenBg, bodyFont: getComputedStyle(document.body).fontFamily,
    scheme: document.body.getAttribute('data-md-color-scheme'),
    scrollW: doc.scrollWidth, clientW: doc.clientWidth,
    sidebar: side && vis(side) ? box(side) : null, toc: toc && vis(toc) ? box(toc) : null,
    navToggle: vis(document.querySelector('.docs-drawer')),
    tabs: vis(document.querySelector('.md-tabs')), article: article && vis(article) ? box(article) : null,
    h1: (() => { const h = document.querySelector('.md-content h1'); return h ? parseFloat(getComputedStyle(h).fontSize) : 0; })(),
    bodySize: parseFloat(getComputedStyle(document.body).fontSize),
    codes, tables, hasSearch: !!search, vw: innerWidth,
  };
})()
"""

SEARCH_JS: Final[str] = r"""
(async () => {
  const toggle = document.querySelector('[data-md-toggle=search]'); if (toggle) { toggle.checked = true; toggle.dispatchEvent(new Event('change', {bubbles: true})); }
  const input = document.querySelector('input[data-md-component=search-query]'); if (!input) return -1;
  input.focus(); input.value = %(query)r; input.dispatchEvent(new Event('input', {bubbles: true}));
  const end = Date.now() + %(wait)d;
  while (Date.now() < end) { const n = document.querySelectorAll('.md-search-result__item').length; if (n) return n; await new Promise((r) => setTimeout(r, 200)); }
  return 0;
})()
"""


def judge(name: str, probe: dict[str, Any], width: int, scheme: str) -> list[str]:
    """Return one message per rule the probe breaks."""
    out: list[str] = []
    if not probe["sheets"] or all(n <= 0 for n in probe["sheets"]):
        out.append("no stylesheet with rules loaded")
    if probe["bodyBg"] != probe["tokenBg"] or probe["scheme"] != (
        "slate" if scheme == "dark" else "default"
    ):
        out.append(
            f"{scheme} scheme not applied: body {probe['bodyBg']} vs token {probe['tokenBg']}, scheme {probe['scheme']}"
        )
    dark_bg = [
        int(float(x))
        for x in probe["bodyBg"].replace("rgba(", "").replace("rgb(", "").rstrip(")").split(",")[:3]
    ]
    if (sum(dark_bg) < 384) != (scheme == "dark"):
        out.append(f"page background {probe['bodyBg']} is not a {scheme} surface")
    if probe["scrollW"] > probe["clientW"] + SLACK:
        out.append(f"scrolls sideways: {probe['scrollW']} > {probe['clientW']}")
    if not probe["article"]:
        out.append("article not visible")
    if width >= SQ.DESKTOP_WIDTH:
        for key, label in (("sidebar", "guide rail"), ("toc", "table of contents")):
            box = probe[key]
            if name == "landing" and key == "toc":
                continue
            if not box or box["w"] < 100 or box["x"] < -SLACK or box["r"] > probe["vw"] + SLACK:
                out.append(f"{label} not laid out: {box}")
            elif probe["article"] and not (
                box["r"] <= probe["article"]["x"] + SLACK
                or box["x"] >= probe["article"]["r"] - SLACK
            ):
                out.append(f"{label} overlaps the article")
        if not probe["tabs"]:
            out.append("tab bar not visible")
    elif not probe["navToggle"]:
        out.append("navigation toggle not visible on the phone")
    if probe["h1"] <= probe["bodySize"] * 1.5:
        out.append(f"heading {probe['h1']}px is not larger than body text {probe['bodySize']}px")
    if name == "guide" and not probe["codes"]:
        out.append("the guide page shows no code block")
    for i, code in enumerate(probe["codes"]):
        if (
            "mono" not in code["font"].lower()
            and "consolas" not in code["font"].lower()
            and "menlo" not in code["font"].lower()
        ):
            out.append(f"code block {i} is not monospace: {code['font']}")
        if code["bg"] == code["pageBg"] and code["border"] in ("0px", ""):
            out.append(f"code block {i} has neither its own background nor a border")
        if code["pad"] < 8:
            out.append(f"code block {i} has no padding")
        if not code["fits"]:
            out.append(f"code block {i} sticks out of the article")
    if name == "reference" and not probe["tables"]:
        out.append("the reference page shows no table")
    for i, table in enumerate(probe["tables"]):
        if table["pad"] < 4 or table["border"] in ("0px", ""):
            out.append(f"table {i} is not styled")
        if not table["fits"]:
            out.append(f"table {i} sticks out of the article")
    if not probe["hasSearch"]:
        out.append("no search box")
    return out


def check_one(
    chrome: Any, base: str, name: str, path: str, size: tuple[int, int], scheme: str, out_dir: Path
) -> list[str]:
    """Load one page at one size and scheme; return the failed rules."""
    width, height = size
    target = chrome.send("Target.createTarget", {"url": "about:blank"})["targetId"]
    session = chrome.send("Target.attachToTarget", {"targetId": target, "flatten": True})[
        "sessionId"
    ]
    errors: list[str] = []
    try:
        for domain in ("Page", "Runtime", "Network", "Log"):
            chrome.send(f"{domain}.enable", session=session)
        chrome.send("Page.setLifecycleEventsEnabled", {"enabled": True}, session=session)
        chrome.send(
            "Emulation.setDeviceMetricsOverride",
            {
                "width": width,
                "height": height,
                "deviceScaleFactor": 1,
                "mobile": width < SQ.PHONE_WIDTH,
            },
            session=session,
        )
        chrome.send(
            "Emulation.setEmulatedMedia",
            {"features": [{"name": "prefers-color-scheme", "value": scheme}]},
            session=session,
        )
        chrome.send(
            "Page.addScriptToEvaluateOnNewDocument",
            {"source": "try{localStorage.clear()}catch(e){}"},
            session=session,
        )
        chrome.send("Network.setCacheDisabled", {"cacheDisabled": True}, session=session)
        url = base.rstrip("/") + path
        answer = chrome.send("Page.navigate", {"url": url}, session=session)
        if answer.get("errorText"):
            return [f"navigation to {url} failed: {answer['errorText']}"]
        if not chrome.wait_event(
            session, lambda e: e.get("method") == "Page.loadEventFired", SQ.LOAD_TIMEOUT_S
        ):
            errors.append(f"{url} did not finish loading")
        chrome.wait_event(
            session,
            lambda e: (
                (e.get("method"), e.get("params", {}).get("name"))
                == ("Page.lifecycleEvent", "networkIdle")
            ),
            SQ.IDLE_TIMEOUT_S,
        )
        time.sleep(0.5)
        if scheme == "dark":
            # The docs are light by default whatever the system prefers (owner ruling 2026-12-17); the dark
            # scheme is reached through the palette switch, as a visitor does.
            first = chrome.send(
                "Runtime.evaluate",
                {
                    "expression": "document.body.getAttribute('data-md-color-scheme')",
                    "returnByValue": True,
                },
                session=session,
            )
            if first.get("result", {}).get("value") != "default":
                errors.append(
                    "a dark system without a stored choice did not get the light docs scheme"
                )
            chrome.send(
                "Runtime.evaluate",
                {"expression": DARK_JS, "returnByValue": True},
                session=session,
            )
            time.sleep(0.5)
        result = chrome.send(
            "Runtime.evaluate", {"expression": PROBE_JS, "returnByValue": True}, session=session
        )
        if result.get("exceptionDetails"):
            return errors + [f"the probe failed: {result['exceptionDetails'].get('text')}"]
        errors += judge(name, result["result"]["value"], width, scheme)
        metrics = chrome.send("Page.getLayoutMetrics", session=session)
        content = metrics.get("cssContentSize") or metrics["contentSize"]
        image = chrome.send(
            "Page.captureScreenshot",
            {
                "format": "png",
                "captureBeyondViewport": True,
                "clip": {
                    "x": 0,
                    "y": 0,
                    "width": width,
                    "height": min(content["height"], SQ.SCREENSHOT_MAX_PX),
                    "scale": 1,
                },
            },
            session=session,
            timeout=60,
        )
        (out_dir / f"{name}-{width}x{height}-{scheme}.png").write_bytes(
            base64.b64decode(image["data"])
        )
        found = chrome.send(
            "Runtime.evaluate",
            {
                "expression": SEARCH_JS
                % {"query": SEARCH_QUERY, "wait": int(SEARCH_WAIT_S * 1000)},
                "awaitPromise": True,
                "returnByValue": True,
            },
            session=session,
            timeout=SEARCH_WAIT_S + 20,
        )
        count = found.get("result", {}).get("value", -1)
        if not isinstance(count, int) or count <= 0:
            errors.append(f"search for {SEARCH_QUERY!r} gave no result ({count})")
        errors += SQ.console_errors(chrome.events(session))
    finally:
        with contextlib.suppress(RuntimeError):
            chrome.send("Target.closeTarget", {"targetId": target})
    return errors


def main(argv: list[str] | None = None) -> int:
    """Run the check; return the exit status."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("target", help="a built site directory with docs/ or the public site URL")
    parser.add_argument("--out", default="docs-quality")
    parser.add_argument("--chrome", default=None)
    parser.add_argument("--no-sandbox", action="store_true")
    args = parser.parse_args(argv)
    binary = SQ.find_chrome(args.chrome)
    if binary is None:
        sys.stderr.write("docs_quality: no Chrome found\n")
        return 2
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    failed = 0
    with SQ.served(args.target) as base:
        chrome = SQ.Chrome(binary, args.no_sandbox)
        try:
            for name, path in PAGES:
                for size in SQ.VIEWPORTS:
                    for scheme in SCHEMES:
                        problems = check_one(chrome, base, name, path, size, scheme, out_dir)
                        failed += len(problems)
                        status = "FAIL" if problems else "ok"
                        sys.stdout.write(f"{status} {path} {size[0]}x{size[1]} {scheme}\n")
                        for problem in problems:
                            sys.stdout.write(f"  {path} {size[0]}x{size[1]} {scheme}: {problem}\n")
        finally:
            chrome.close()
    sys.stdout.write(
        f"{len(PAGES)} pages x {len(SQ.VIEWPORTS)} sizes x {len(SCHEMES)} schemes, {failed} failed rules\n"
    )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
