"""The top bar's three mega panels: their items, and their behaviour in a real browser (skipped without Chrome)."""
# ruff: noqa: E501  (long lines are JavaScript run in the browser and one markup pattern)

from __future__ import annotations

import base64
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest
from site_browser import site_browser

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"
TOP = ROOT / "website" / "src" / "next" / "sections" / "top.html"
EXPECTED_ITEMS = {"features": 11, "platforms": 6, "resources": 11, "community": 2}


def _quality() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "site_quality", ROOT / "scripts" / "site_quality.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def _panels(html: str) -> list[list[str]]:
    """Return the item anchors of each ``top-menu`` panel (the language list excluded), in page order."""
    top = html[html.index('<header id="top"') : html.index("</header>")]
    result = []
    for details in re.findall(r'<details class="top-menu">.*?</details>', top, re.S):
        result.append(re.findall(r'<a class="top-item".*?</a>', details, re.S))
    return result


def test_each_menu_lists_its_items_with_icon_name_line_and_link() -> None:
    panels = _panels(TOP.read_text(encoding="utf-8"))
    assert [len(p) for p in panels] == list(EXPECTED_ITEMS.values())
    for item in (a for panel in panels for a in panel):
        assert re.search(
            r'<svg class="top-item-icon" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"',
            item,
        )
        assert re.search(r'<span class="top-item-name">\{\{[a-z_.0-9]+\}\}</span>', item)
        assert re.search(r'<span class="top-item-desc">\{\{[a-z_.0-9]+\}\}</span>', item)
        assert re.search(
            r'href="(/docs/[a-z/-]*|(?:\[\[home\]\])?#[a-z-]+|https://github\.com/dreamference/ragon[^"]*|https://dreamference\.ai/papers/ragon\.pdf)"',
            item,
        )


def test_item_links_resolve_on_the_built_page_and_in_the_docs() -> None:
    page = (WEBSITE / "en" / "index.html").read_text(encoding="utf-8")
    ids = set(re.findall(r'\bid="([^"]+)"', page))
    for panel in _panels(TOP.read_text(encoding="utf-8")):
        for item in panel:
            href = re.search(r'href="([^"]+)"', item).group(1)  # type: ignore[union-attr]
            if href.startswith("#"):
                assert href[1:] in ids, href
            elif href.startswith("/docs/"):
                rest = href[len("/docs/") :].strip("/")
                assert (ROOT / "docs" / ((rest or "index") + ".md")).is_file(), href


def test_every_built_page_carries_all_items_and_every_language_has_them() -> None:
    languages = json.loads((WEBSITE / "src" / "languages.json").read_text(encoding="utf-8"))
    for lang in languages:
        page = (WEBSITE / lang["code"] / "index.html").read_text(encoding="utf-8")
        assert [len(p) for p in _panels(page)] == list(EXPECTED_ITEMS.values()), lang["code"]
        assert "{{" not in page


def _chrome() -> Iterator[Any]:
    sq = _quality()
    chrome = sq.Chrome(site_browser(), True)
    try:
        yield chrome
    finally:
        chrome.close()


@pytest.fixture(scope="module")
def chrome() -> Iterator[Any]:
    yield from _chrome()


@pytest.fixture(scope="module")
def base() -> Iterator[str]:
    with _quality().served(str(WEBSITE)) as address:
        yield address


class Page:
    """One browser tab at one size, driven with real key and mouse events."""

    def __init__(self, chrome: Any, url: str, size: tuple[int, int]) -> None:
        self.chrome = chrome
        self.target = chrome.send("Target.createTarget", {"url": "about:blank"})["targetId"]
        self.session = chrome.send(
            "Target.attachToTarget", {"targetId": self.target, "flatten": True}
        )["sessionId"]
        chrome.send("Page.enable", session=self.session)
        chrome.send(
            "Emulation.setDeviceMetricsOverride",
            {"width": size[0], "height": size[1], "deviceScaleFactor": 1, "mobile": size[0] < 600},
            session=self.session,
        )
        chrome.send("Page.navigate", {"url": url}, session=self.session)
        chrome.wait_event(self.session, lambda e: e.get("method") == "Page.loadEventFired", 30)

    def js(self, expression: str) -> Any:
        result = self.chrome.send(
            "Runtime.evaluate",
            {"expression": expression, "returnByValue": True},
            session=self.session,
        )
        return result["result"].get("value")

    def key(self, key: str, code: str, vk: int, text: str = "") -> None:
        for kind in ("keyDown", "keyUp"):
            event = {"type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vk}
            if text and kind == "keyDown":
                event["text"] = text
            self.chrome.send("Input.dispatchKeyEvent", event, session=self.session)

    def click(self, x: float, y: float) -> None:
        for kind in ("mousePressed", "mouseReleased"):
            self.chrome.send(
                "Input.dispatchMouseEvent",
                {"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1},
                session=self.session,
            )

    def click_selector(self, selector: str) -> None:
        box = self.js(
            f"(()=>{{const r=document.querySelector({json.dumps(selector)}).getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]}})()"
        )
        self.click(box[0], box[1])

    def shot(self, path: Path) -> None:
        image = self.chrome.send("Page.captureScreenshot", {"format": "png"}, session=self.session)
        path.write_bytes(base64.b64decode(image["data"]))

    def close(self) -> None:
        self.chrome.send("Target.closeTarget", {"targetId": self.target})


STATE = """(() => ({
  open: [...document.querySelectorAll('.top > .top-nav > .top-menu')].map(m => m.open),
  focus: document.activeElement ? (document.activeElement.closest('.top-item') ? 'item' : document.activeElement.tagName + '.' + document.activeElement.className) : '',
  expanded: [...document.querySelectorAll('.top-nav > .top-menu > summary')].map(s => s.getAttribute('aria-expanded'))
}))()"""

BUTTON = ".top-nav > .top-menu:nth-of-type({n}) > summary"


def test_keyboard_opens_one_panel_at_a_time_and_escape_returns_focus(
    chrome: Any, base: str
) -> None:
    page = Page(chrome, base + "en/", (1440, 900))
    try:
        # Mouse not over the bar: hover must not interfere with the key checks.
        page.js("document.querySelector('.top-nav > .top-menu:nth-of-type(1) > summary').focus()")
        page.key("Enter", "Enter", 13, "\r")
        state = page.js(STATE)
        assert state["open"][:3] == [True, False, False] and state["focus"] == "item"
        page.key("Escape", "Escape", 27)
        state = page.js(STATE)
        assert state["open"][:3] == [False, False, False] and state["focus"].startswith("SUMMARY")
        page.key(" ", "Space", 32, " ")
        assert page.js(STATE)["open"][:3] == [True, False, False]
        page.key("Escape", "Escape", 27)
        page.js("document.querySelector('.top-nav > .top-menu:nth-of-type(2) > summary').focus()")
        page.key("ArrowDown", "ArrowDown", 40)
        assert page.js(STATE)["open"][:3] == [False, True, False]
        page.key("ArrowDown", "ArrowDown", 40)
        assert page.js("document.activeElement.closest('.top-item') !== null")
        # Opening another panel closes this one.
        page.js("document.querySelector('.top-nav > .top-menu:nth-of-type(3) > summary').focus()")
        page.key("Enter", "Enter", 13, "\r")
        assert page.js(STATE)["open"][:3] == [False, False, True]
        # A click outside closes it.
        page.click(20, 700)
        assert page.js(STATE)["open"][:3] == [False, False, False]
    finally:
        page.close()


def test_features_panel_is_wide_in_three_columns_under_the_bar(chrome: Any, base: str) -> None:
    page = Page(chrome, base + "en/", (1440, 900))
    try:
        page.click_selector(BUTTON.format(n=1))
        box = page.js("""(() => {
          const p = document.querySelector('.top-nav > .top-menu:nth-of-type(1) .top-menu-list').getBoundingClientRect();
          const xs = new Set([...document.querySelectorAll('.top-nav > .top-menu:nth-of-type(1) .top-item')].map(a => Math.round(a.getBoundingClientRect().x)));
          const h = document.querySelector('.top').getBoundingClientRect();
          return {w: p.width, top: p.top, bottom: p.bottom, hb: h.bottom, cols: xs.size, vw: innerWidth, left: p.left, right: p.right};
        })()""")
        assert box["cols"] == 3 and 800 <= box["w"] <= 900
        assert box["top"] >= box["hb"] - 16 and box["bottom"] < 900
        assert box["left"] >= 0 and box["right"] <= box["vw"]
    finally:
        page.close()


def test_phone_menu_shows_the_groups_inside_the_opened_menu(chrome: Any, base: str) -> None:
    page = Page(chrome, base + "en/", (390, 844))
    try:
        page.click_selector(".top-menu-toggle")
        assert page.js("document.querySelector('.top').classList.contains('is-open')")
        page.click_selector(BUTTON.format(n=1))
        assert page.js(STATE)["open"][:1] == [True]
        fits = page.js("""(() => {
          const items = [...document.querySelectorAll('.top-nav > .top-menu:nth-of-type(1) .top-item')];
          return {n: items.length, wide: items.some(a => a.getBoundingClientRect().right > innerWidth + 1), scroll: document.documentElement.scrollWidth > innerWidth};
        })()""")
        assert fits == {"n": 11, "wide": False, "scroll": False}
    finally:
        page.close()


@pytest.mark.parametrize("language", sorted(p.stem for p in (WEBSITE / "i18n").glob("*.json")))
def test_phone_menu_does_not_scroll_sideways(chrome: Any, base: str, language: str) -> None:
    """At 390 px the front page stays 390 px wide with the menu closed and open (#2553)."""
    page = Page(chrome, base + ("" if language == "en" else f"{language}/"), (390, 844))
    widths = "[document.documentElement.scrollWidth, innerWidth]"
    try:
        assert page.js(widths) == [390, 390], "closed"
        page.click_selector(".top-menu-toggle")
        assert page.js("document.querySelector('.top').classList.contains('is-open')")
        if shots := os.environ.get("MENU_SHOTS"):
            page.shot(Path(shots) / f"menu-{language}.png")
        assert page.js(widths) == [390, 390], "open"
    finally:
        page.close()


def test_terminal_keys_follow_the_arabic_tab_strip(chrome: Any, base: str) -> None:
    page = Page(chrome, base + "ar/", (1440, 900))
    try:
        assert (
            page.js("getComputedStyle(document.querySelector('.terminal-tabs')).direction") == "rtl"
        )
        page.js("document.querySelector('#terminal-tab-2').focus()")
        page.key("ArrowRight", "ArrowRight", 39)
        assert page.js("document.activeElement.id") == "terminal-tab-1"
        page.key("ArrowLeft", "ArrowLeft", 37)
        assert page.js("document.activeElement.id") == "terminal-tab-2"
        assert page.js("document.activeElement.getAttribute('aria-selected')") == "true"
    finally:
        page.close()


def _node_binary() -> str:
    found = shutil.which("node")
    if not found and hasattr(os, "getuid"):
        import pwd

        candidate = Path(pwd.getpwuid(os.getuid()).pw_dir) / ".local" / "bin" / "node"
        if candidate.is_file() and os.access(candidate, os.X_OK):
            found = str(candidate)
    if not found:
        pytest.skip("Node.js is required to execute next.js in a stub window")
    return os.path.realpath(found)


def _menu_hrefs(page: Path) -> list[str]:
    """Return the links of the page's language menu only: other links also carry ``hreflang``."""
    menus = re.findall(
        r'<div class="[^"]*\btop-lang-list\b[^"]*"[^>]*>(.*?)</div>',
        page.read_text(encoding="utf-8"),
        re.DOTALL,
    )
    assert len(menus) == 1, page
    hrefs = re.findall(r'<a href="([^"]+)"[^>]*hreflang=', menus[0])
    assert len(hrefs) == 20, page
    return hrefs


def test_root_redirect_keeps_anchor_and_chosen_language(tmp_path: Path) -> None:
    """Tracker #4881: root redirect keeps query + fragment, honours chosen language, tolerates blocked storage."""
    spec = importlib.util.spec_from_file_location(
        "menus_builder", WEBSITE / "src" / "website_builder.py"
    )
    assert spec is not None and spec.loader is not None
    builder_mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(builder_mod)
    builder_mod.WebsiteBuilder.build_front(tmp_path)

    driver = tmp_path / "run_next.js"
    driver.write_text(
        r"""
const fs = require("fs");
const vm = require("vm");
const [scriptPath, hrefsRootJson, hrefsPrivacyJson] = process.argv.slice(2);
const code = fs.readFileSync(scriptPath, "utf8");
const hrefsRoot = JSON.parse(hrefsRootJson);
const hrefsPrivacy = JSON.parse(hrefsPrivacyJson);

function runPage({ pathname = "/", search = "", hash = "", languages = ["en-US"], storage = {}, blockStorage = false, hrefs = hrefsRoot }) {
  const replaced = [];
  let focused = null;
  const listeners = new Map();
  const makeLink = (href) => {
    const linkListeners = {};
    return {
      getAttribute: (k) => (k === "href" ? href : null),
      addEventListener: (ev, fn) => { linkListeners[ev] = fn; },
      click: () => { if (linkListeners.click) linkListeners.click({ preventDefault() {} }); },
      focus: () => { focused = href; },
    };
  };
  const links = hrefs.map(makeLink);
  const summary = { focus: () => { focused = "summary"; } };
  const menu = {
    open: false,
    querySelectorAll: (sel) => (sel === ".top-lang-list a" ? links : []),
    querySelector: (sel) => (sel === "summary" ? summary : null),
    addEventListener: (ev, fn) => { listeners.set(ev, fn); },
  };
  const doc = {
    documentElement: { getAttribute: () => "light", setAttribute() {} },
    querySelectorAll: () => [],
    querySelector: (sel) => (sel === ".top-langmenu" ? menu : null),
    getElementById: () => null,
    addEventListener() {},
  };
  const win = {
    document: doc,
    location: { pathname, search, hash, replace: (u) => replaced.push(u) },
    navigator: { languages, language: languages[0] || "" },
    matchMedia: () => ({ matches: false, addEventListener() {} }),
  };
  if (blockStorage === "getter") {
    Object.defineProperty(win, "localStorage", {
      get() { throw new Error("SecurityError: storage disabled"); },
    });
  } else if (blockStorage === "methods") {
    win.localStorage = {
      getItem() { throw new Error("SecurityError"); },
      setItem() { throw new Error("QuotaExceededError"); },
    };
  } else {
    win.localStorage = {
      getItem: (k) => (Object.prototype.hasOwnProperty.call(storage, k) ? storage[k] : null),
      setItem: (k, v) => { storage[k] = String(v); },
    };
  }
  const ctx = vm.createContext({
    window: win,
    document: doc,
    navigator: win.navigator,
    location: win.location,
    matchMedia: win.matchMedia,
    setTimeout: () => 1,
    clearTimeout() {},
  });
  vm.runInContext(code, ctx);
  return { replaced, links, menu, summary, listeners, getFocused: () => focused, storage };
}

const out = {};
// 1. Fragment and query are kept on root redirect.
out.anchorAndQuery = runPage({ pathname: "/", search: "?ref=docs", hash: "#benchmarks", languages: ["en-US"] }).replaced;
out.indexAnchor = runPage({ pathname: "/index.html", hash: "#fit", languages: ["de-DE", "en-US"] }).replaced;
// 2. Old install anchor redirect after lang.js still reaches the install docs page.
out.legacyInstall = runPage({ pathname: "/en/", hash: "#install-macos", languages: ["en-US"] }).replaced;
// An old install link on the root is one navigation to the docs, with the incoming query.
out.rootLegacy = runPage({ pathname: "/", search: "?ref=docs", hash: "#install-macos", languages: ["en-US"] }).replaced;
out.rootInstall = runPage({ pathname: "/index.html", hash: "#install", languages: ["de-DE"] }).replaced;
// 3. Picked language wins over browser preference (both front page and subpage language switchers).
const shared = {};
const dePage = runPage({ pathname: "/de/", languages: ["de-DE"], storage: shared });
dePage.links.find((l) => l.getAttribute("href") === "/en/").click();
out.storedAfterEnClick = shared.lang || null;
out.logoAfterEnChoice = runPage({ pathname: "/", hash: "#features", languages: ["de-DE"], storage: shared }).replaced;

const subShared = {};
const privPage = runPage({ pathname: "/en/privacy/", languages: ["en-US"], storage: subShared, hrefs: hrefsPrivacy });
privPage.links.find((l) => l.getAttribute("href") === "/fr/privacy/").click();
out.afterPrivacyChoice = runPage({ pathname: "/", search: "?from=nav", hash: "#companies", languages: ["en-US"], storage: subShared }).replaced;

// 4. Blocked storage (throwing getter and throwing methods) does not break the redirect, clicks or the keyboard menu.
// The root leaves at once, so the menu is used on the page it lands on.
out.blockedGetter = runPage({ pathname: "/", hash: "#benchmarks", languages: ["de-DE"], blockStorage: "getter" }).replaced;
const landed = runPage({ pathname: "/de/", languages: ["de-DE"], blockStorage: "getter" });
landed.links[0].click();
landed.listeners.get("keydown")({ key: "ArrowDown", target: landed.summary, preventDefault() {} });
out.blockedMenu = { replaced: landed.replaced, open: landed.menu.open, focused: landed.getFocused() };

const blockedMethods = runPage({ pathname: "/", search: "?q=1", hash: "#fit", languages: ["ja-JP"], blockStorage: "methods" });
blockedMethods.links[0].click();
out.blockedMethods = blockedMethods.replaced;

process.stdout.write(JSON.stringify(out));
""",
        encoding="utf-8",
    )

    node = _node_binary()
    # The committed script with the committed pages, the built script with the built pages.
    for site in (WEBSITE, tmp_path):
        script_path = site / "next" / "next.js"
        hrefs_root = _menu_hrefs(site / "index.html")
        hrefs_privacy = _menu_hrefs(site / "de" / "privacy" / "index.html")
        ran = subprocess.run(
            [
                node,
                str(driver),
                str(script_path),
                json.dumps(hrefs_root),
                json.dumps(hrefs_privacy),
            ],
            capture_output=True,
            text=True,
            check=True,
            timeout=30,
        )
        res = json.loads(ran.stdout)
        assert res["anchorAndQuery"] == ["/en/?ref=docs#benchmarks"], script_path
        assert res["indexAnchor"] == ["/de/#fit"], script_path
        assert res["legacyInstall"] == ["/docs/get-started/installation/#install-macos"], (
            script_path
        )
        assert res["rootLegacy"] == ["/docs/get-started/installation/?ref=docs#install-macos"], (
            script_path
        )
        assert res["rootInstall"] == ["/docs/get-started/installation/"], script_path
        assert res["storedAfterEnClick"] == "en", script_path
        assert res["logoAfterEnChoice"] == ["/en/#features"], script_path
        assert res["afterPrivacyChoice"] == ["/fr/?from=nav#companies"], script_path
        assert res["blockedGetter"] == ["/de/#benchmarks"], script_path
        assert res["blockedMenu"] == {
            "replaced": [],
            "open": True,
            "focused": hrefs_root[0],
        }, script_path
        assert res["blockedMethods"] == ["/ja/?q=1#fit"], script_path
