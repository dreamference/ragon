"""Rendered quality check of the product site: load its pages in headless Chrome and check what a visitor sees.

The front page once went live unstyled (its classes had no rules in the stylesheet it linked) while every text
check passed; nothing had rendered it. This script renders the front page in English, in German and in Arabic
(right to left) and one inner page (``/docs/`` or the English privacy page), each at 1440x900 and at 390x844,
and checks, for every page and size:

- stylesheet: every linked stylesheet loaded with rules, and it applied: the body's colours are the design
  tokens' (``--bg``/``--ink`` or ``--color-bg``/``--color-ink`` when the page defines them), its font and margin
  are not the browser's defaults, and the main heading's look differs from a default ``<h1>``;
- overflow: the page does not scroll sideways;
- pictures: no image, picture, video or large SVG is wider than its column or taller than the viewport;
- top bar: the page's first ``<header>`` is a bar (a row of items at the desktop size, not a bullet list);
- heading: the main heading (the first visible ``<h1>``) is the largest text on the page;
- console: no console error, no uncaught exception, no failed request (status 400 or more, or a network error);
- contrast: the main heading's text contrast against its background is at least 4.5:1.

TARGET is a built site directory (served on a free local port for the run, then stopped by pid) or a public URL.
One full-page screenshot per page and size goes into ``--out``. It prints one line per failed rule and exits 1
when any rule fails, 2 when it cannot run (no Chrome, the target does not answer).

    python scripts/site_quality.py _site --out site-quality
    python scripts/site_quality.py https://ragon.dreamference.ai/ --expect-build <sha>
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

VIEWPORTS: Final[tuple[tuple[int, int], ...]] = ((1440, 900), (390, 844))
# The front page in English, two other languages (the second one right to left), then the first inner page found.
FRONT_PAGES: Final[tuple[str, ...]] = ("/", "/de/", "/ar/")
INNER_PAGES: Final[tuple[str, ...]] = ("/docs/", "/en/privacy/")
CHROME_NAMES: Final[tuple[str, ...]] = (
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
)
LOAD_TIMEOUT_S: Final[float] = 30.0
IDLE_TIMEOUT_S: Final[float] = 8.0
MIN_HEADING_CONTRAST: Final[float] = 4.5
# The top bar may take this share of the viewport's height at most (a bullet list of its links takes far more).
TOP_BAR_MAX_SHARE: Final[float] = 0.35
# A picture is checked when it is at least this wide (icons are not pictures).
PICTURE_MIN_PX: Final[int] = 48
# Measurements are rounded: one pixel of slack for subpixel layout.
SLACK_PX: Final[float] = 1.0
BUILD_FILE: Final[str] = "build.txt"
# DevTools messages on the pipe end with a NUL byte.
MESSAGE_END: Final[bytes] = b"\0"
# Below this width the page is emulated as a phone; from DESKTOP_WIDTH on the top bar must be one row.
PHONE_WIDTH: Final[int] = 800
DESKTOP_WIDTH: Final[int] = 1000
# Item centres are grouped in rows of 12 px; two rows allow a wrapped button or a raised logo.
TOP_BAR_MAX_ROWS: Final[int] = 2
HTTP_OK: Final[int] = 200
HTTP_ERROR: Final[int] = 400
SCREENSHOT_MAX_PX: Final[int] = 16000
RGB_CHANNELS: Final[int] = 3
# WCAG 2's sRGB linearisation threshold.
SRGB_LINEAR_LIMIT: Final[float] = 0.03928

# Runs in the page after load; returns the measurements the rules are judged on (see judge()).
PROBE_JS: Final[str] = r"""
(async () => {
  const px = (v) => parseFloat(v) || 0;
  const visible = (el) => {
    const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    // checkVisibility() also hides the content of a closed <details> and of opacity 0 popovers.
    const shown = { opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true };
    if (el.checkVisibility && !el.checkVisibility(shown)) return false;
    return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
  };
  const toRgb = (value) => {
    const probe = document.createElement('span');
    probe.style.color = value.trim();
    document.body.appendChild(probe);
    const rgb = getComputedStyle(probe).color;
    probe.remove();
    return rgb;
  };
  const parse = (c) => (c.match(/[\d.]+/g) || []).map(Number);
  const background = (el) => {
    for (let node = el; node; node = node.parentElement) {
      const c = parse(getComputedStyle(node).backgroundColor);
      if (c.length >= 3 && (c.length < 4 || c[3] > 0.5)) return getComputedStyle(node).backgroundColor;
    }
    return 'rgb(255, 255, 255)';
  };
  // The browser's defaults: a blank frame with an unstyled body and h1.
  const frame = document.createElement('iframe');
  frame.style.cssText = 'position:absolute;width:400px;height:200px;left:-9999px;top:0;border:0';
  frame.srcdoc = '<!doctype html><html><body><h1>x</h1></body></html>';
  const loaded = new Promise((done) => { frame.onload = done; setTimeout(done, 3000); });
  document.body.appendChild(frame);
  await loaded;
  let defaults = null;
  try {
    const fd = frame.contentDocument, fb = fd.body, fh = fd.querySelector('h1');
    const bs = frame.contentWindow.getComputedStyle(fb), hs = frame.contentWindow.getComputedStyle(fh);
    defaults = {
      bodyFont: bs.fontFamily, bodyMargin: bs.marginTop, bodyColor: bs.color,
      h1Font: hs.fontFamily, h1Size: hs.fontSize, h1Weight: hs.fontWeight, h1Height: hs.lineHeight,
      h1Spacing: hs.letterSpacing, h1Margin: hs.marginTop,
    };
  } catch (e) { defaults = null; }
  frame.remove();

  const root = getComputedStyle(document.documentElement), body = getComputedStyle(document.body);
  const token = (names) => {
    for (const n of names) { const v = root.getPropertyValue(n); if (v && v.trim()) return [n, toRgb(v)]; }
    return null;
  };
  const sheets = [...document.querySelectorAll('link[rel~="stylesheet"]')].map((link) => {
    let rules = -1;
    try { rules = link.sheet ? link.sheet.cssRules.length : -1; } catch (e) { rules = -2; }
    return { href: link.getAttribute('href'), rules };
  });

  const h1 = [...document.querySelectorAll('h1')].find(visible) || null;
  let heading = null;
  if (h1) {
    const hs = getComputedStyle(h1);
    heading = {
      text: h1.textContent.trim().slice(0, 60), size: px(hs.fontSize), font: hs.fontFamily,
      weight: hs.fontWeight, lineHeight: hs.lineHeight, spacing: hs.letterSpacing, margin: hs.marginTop,
      color: hs.color, fill: hs.webkitTextFillColor, clip: hs.webkitBackgroundClip || hs.backgroundClip,
      background: background(h1),
    };
  }
  let largest = { size: 0, tag: '', text: '' };
  for (const el of document.body.querySelectorAll('*')) {
    if (el === h1 || (h1 && h1.contains(el)) || ['SCRIPT', 'STYLE', 'NOSCRIPT', 'svg'].includes(el.tagName)) continue;
    if (el.closest('svg')) continue;
    const own = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim().length > 1);
    if (!own || !visible(el)) continue;
    const size = px(getComputedStyle(el).fontSize);
    if (size <= largest.size) continue;
    const named = el.className && typeof el.className === 'string' ? '.' + el.className.split(' ')[0] : '';
    largest = { size, tag: el.tagName.toLowerCase() + named, text: el.textContent.trim().slice(0, 40) };
  }

  const pictures = [];
  for (const el of document.querySelectorAll('img, picture, video, svg')) {
    if (el.tagName.toLowerCase() === 'svg' && el.parentElement && el.parentElement.closest('svg')) continue;
    if (el.tagName.toLowerCase() === 'img' && el.parentElement && el.parentElement.tagName === 'PICTURE') continue;
    if (!visible(el)) continue;
    const r = el.getBoundingClientRect();
    if (r.width < PICTURE_MIN_PX && r.height < PICTURE_MIN_PX) continue;
    let column = el.parentElement;
    while (column && getComputedStyle(column).display.startsWith('inline')) column = column.parentElement;
    const cs = column ? getComputedStyle(column) : null;
    const columnWidth = column ? column.clientWidth - px(cs.paddingLeft) - px(cs.paddingRight) : innerWidth;
    const overflowHidden = column && cs.overflowX !== 'visible';
    pictures.push({
      tag: el.tagName.toLowerCase(),
      name: (el.getAttribute('src') || el.getAttribute('class') || el.getAttribute('aria-label') || '').slice(0, 60),
      width: r.width, height: r.height, column: columnWidth, clipped: !!overflowHidden,
    });
  }

  const header = document.querySelector('body header, [role="banner"]');
  let top = null;
  if (header) {
    const r = header.getBoundingClientRect();
    // The bar's own items: visible links and buttons inside the bar's box (an open menu below it is not the bar).
    const items = [...header.querySelectorAll('a, button, summary')].filter(visible)
      .map((el) => el.getBoundingClientRect())
      .filter((b) => b.top + b.height / 2 >= r.top && b.top + b.height / 2 <= r.bottom);
    const rows = new Set(items.map((b) => Math.round((b.top + b.height / 2) / 12)));
    const bulleted = (li) =>
      getComputedStyle(li).display === 'list-item' && getComputedStyle(li).listStyleType !== 'none';
    const bullets = [...header.querySelectorAll('li')].filter((li) => visible(li) && bulleted(li)).length;
    top = { height: r.height, items: items.length, rows: rows.size, bullets };
  }

  return {
    url: location.href, dir: document.documentElement.dir || body.direction, defaults, sheets,
    body: { font: body.fontFamily, margin: body.marginTop, color: body.color, background: body.backgroundColor,
            htmlBackground: root.backgroundColor },
    tokens: { bg: token(['--bg', '--color-bg']), ink: token(['--ink', '--color-ink']) },
    scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth,
    innerWidth, innerHeight, heading, largest, pictures, top,
    build: (document.querySelector('meta[name="build"]') || {}).content || '',
  };
})()
""".replace("PICTURE_MIN_PX", str(PICTURE_MIN_PX))


class Chrome:
    """Headless Chrome driven over the DevTools protocol on a pipe (``--remote-debugging-pipe``): no packages."""

    def __init__(self, binary: str, no_sandbox: bool) -> None:
        """Start Chrome on a fresh profile and a reader thread for its answers and events."""
        self.profile = tempfile.mkdtemp(prefix="site-quality-chrome-")
        to_chrome_r, self._to_chrome = os.pipe()
        self._from_chrome, from_chrome_w = os.pipe()

        def wire() -> None:
            # Chrome reads commands on fd 3 and writes answers on fd 4; move both ends above 4 first so that
            # neither is overwritten when it already is 3 or 4.
            import fcntl  # POSIX only: the Chrome pipe fds below

            reads = fcntl.fcntl(to_chrome_r, fcntl.F_DUPFD, 10)
            writes = fcntl.fcntl(from_chrome_w, fcntl.F_DUPFD, 10)
            os.dup2(reads, 3)
            os.dup2(writes, 4)

        # Never ask an interactive desktop's locked keyring/Keychain during headless navigation.
        args = [
            binary,
            "--headless=new",
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--hide-scrollbars",
            "--mute-audio",
            "--force-color-profile=srgb",
            f"--user-data-dir={self.profile}",
            "about:blank",
        ]
        if no_sandbox:
            args.insert(1, "--no-sandbox")
        self.process = subprocess.Popen(
            args,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            preexec_fn=wire,
            close_fds=False,
        )
        os.close(to_chrome_r)
        os.close(from_chrome_w)
        self._next_id = 0
        self._lock = threading.Lock()
        self._answers: dict[int, dict[str, Any]] = {}
        self._events: list[dict[str, Any]] = []
        self._cond = threading.Condition()
        self._reader = threading.Thread(target=self._read, daemon=True)
        self._reader.start()

    def _read(self) -> None:
        buffer = b""
        while True:
            try:
                chunk = os.read(self._from_chrome, 1 << 16)
            except OSError:
                chunk = b""
            if not chunk:
                with self._cond:
                    self._answers[-1] = {"error": {"message": "Chrome closed the pipe"}}
                    self._cond.notify_all()
                return
            *messages, buffer = (buffer + chunk).split(MESSAGE_END)
            self._keep([json.loads(raw) for raw in messages])

    def _keep(self, messages: list[dict[str, Any]]) -> None:
        """File each message as the answer to its command or as an event, and wake the waiters."""
        with self._cond:
            for message in messages:
                ident = message.get("id")
                if ident is None:
                    self._events.append(message)
                else:
                    self._answers[ident] = message
            self._cond.notify_all()

    def send(
        self,
        method: str,
        params: dict[str, Any] | None = None,
        session: str | None = None,
        timeout: float = 30.0,
    ) -> dict[str, Any]:
        """Send one command and return its result.

        Raises:
            RuntimeError: When Chrome answers with an error, closes the pipe or does not answer in time.
        """
        with self._lock:
            self._next_id += 1
            ident = self._next_id
        message: dict[str, Any] = {"id": ident, "method": method, "params": params or {}}
        if session:
            message["sessionId"] = session
        os.write(self._to_chrome, json.dumps(message).encode() + b"\0")
        deadline = time.monotonic() + timeout
        with self._cond:
            while ident not in self._answers and -1 not in self._answers:
                left = deadline - time.monotonic()
                if left <= 0:
                    raise RuntimeError(f"Chrome did not answer {method} in {timeout:.0f} s")
                self._cond.wait(left)
            answer = self._answers.pop(ident, None) or self._answers[-1]
        error = answer.get("error")
        if error:
            raise RuntimeError(f"{method}: {error.get('message')}")
        return dict(answer.get("result", {}))

    def events(self, session: str) -> list[dict[str, Any]]:
        """Return the events received so far for one session."""
        with self._cond:
            return [event for event in self._events if event.get("sessionId") == session]

    def wait_event(
        self, session: str, predicate: Callable[[dict[str, Any]], bool], timeout: float
    ) -> bool:
        """Wait until an event of the session matches ``predicate``; False on timeout."""
        deadline = time.monotonic() + timeout
        with self._cond:
            while True:
                if any(predicate(e) for e in self._events if e.get("sessionId") == session):
                    return True
                left = deadline - time.monotonic()
                if left <= 0:
                    return False
                self._cond.wait(left)

    def close(self) -> None:
        """Stop Chrome (by its pid) and remove its profile."""
        with contextlib.suppress(Exception):
            self.send("Browser.close", timeout=5)
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=10)
        for fd in (self._to_chrome, self._from_chrome):
            with contextlib.suppress(OSError):
                os.close(fd)
        shutil.rmtree(self.profile, ignore_errors=True)


@dataclass
class Shot:
    """One page at one size: its measurements, the problems seen while it loaded, and its screenshot."""

    path: str
    width: int
    height: int
    probe: dict[str, Any] = field(default_factory=dict)
    errors: list[str] = field(default_factory=list)
    screenshot: Path | None = None


def rgb(value: str) -> tuple[float, float, float, float]:
    """Parse a computed ``rgb()``/``rgba()`` colour."""
    numbers = [
        float(n)
        for n in value.replace("rgba", "").replace("rgb", "").strip("() ").split(",")
        if n.strip()
    ]
    if len(numbers) < RGB_CHANNELS:
        return (0.0, 0.0, 0.0, 0.0)
    return (numbers[0], numbers[1], numbers[2], numbers[3] if len(numbers) > RGB_CHANNELS else 1.0)


def contrast(foreground: str, background: str) -> float:
    """Return the WCAG contrast ratio of two computed colours (the foreground blended over the background)."""
    fr, fg, fb, fa = rgb(foreground)
    br, bg, bb, _ = rgb(background)
    blended = (fr * fa + br * (1 - fa), fg * fa + bg * (1 - fa), fb * fa + bb * (1 - fa))

    def luminance(color: tuple[float, float, float]) -> float:
        channels = []
        for c in color:
            s = c / 255
            channels.append(s / 12.92 if s <= SRGB_LINEAR_LIMIT else ((s + 0.055) / 1.055) ** 2.4)
        return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2]

    lighter, darker = sorted((luminance(blended), luminance((br, bg, bb))), reverse=True)
    return (lighter + 0.05) / (darker + 0.05)


def stylesheet_rules(p: dict[str, Any]) -> list[str]:
    """Return the problems that show the stylesheet did not load or did not apply."""
    failed = [
        f"stylesheet: {sheet['href']} did not load or has no rules"
        for sheet in p["sheets"]
        if sheet["rules"] <= 0
    ]
    if not p["sheets"]:
        failed.append("stylesheet: the page links no stylesheet")
    defaults, body, tokens = p.get("defaults") or {}, p["body"], p.get("tokens") or {}
    if defaults and body["font"] == defaults.get("bodyFont"):
        failed.append(f"stylesheet: the body font is the browser default ({body['font']})")
    if defaults and body["margin"] == defaults.get("bodyMargin") and body["margin"] not in {"0px"}:
        failed.append(f"stylesheet: the body margin is the browser default ({body['margin']})")
    if tokens.get("bg") and tokens["bg"][1] not in {body["background"], body["htmlBackground"]}:
        failed.append(
            f"stylesheet: the page background is {body['background']}, not the token "
            f"{tokens['bg'][0]} ({tokens['bg'][1]})"
        )
    if tokens.get("ink") and tokens["ink"][1] != body["color"]:
        failed.append(
            f"stylesheet: the body text is {body['color']}, not the token {tokens['ink'][0]} ({tokens['ink'][1]})"
        )
    heading = p.get("heading")
    looks = (
        ("font", "h1Font"),
        ("weight", "h1Weight"),
        ("spacing", "h1Spacing"),
        ("lineHeight", "h1Height"),
    )
    if defaults and heading and all(heading[key] == defaults.get(name) for key, name in looks):
        failed.append("stylesheet: the main heading has the browser's default look")
    return failed


def layout_rules(p: dict[str, Any], width: int) -> list[str]:
    """Return the problems of the page's layout: sideways scroll, oversized pictures, the top bar."""
    failed = []
    if p["scrollWidth"] > p["clientWidth"] + SLACK_PX:
        failed.append(
            f"overflow: the page is {p['scrollWidth']} px wide in a {p['clientWidth']} px window"
        )
    for pic in p["pictures"]:
        if pic["width"] > pic["column"] + SLACK_PX and not pic["clipped"]:
            failed.append(
                f"pictures: {pic['tag']} {pic['name']} is {pic['width']:.0f} px wide in a {pic['column']:.0f} px column"
            )
        if pic["height"] > p["innerHeight"] + SLACK_PX:
            failed.append(
                f"pictures: {pic['tag']} {pic['name']} is {pic['height']:.0f} px tall in a "
                f"{p['innerHeight']} px viewport"
            )
    top = p.get("top")
    if top is None:
        return [*failed, "top bar: the page has no <header>"]
    if top["bullets"]:
        failed.append(f"top bar: {top['bullets']} items show as a bullet list")
    if top["height"] > TOP_BAR_MAX_SHARE * p["innerHeight"]:
        failed.append(f"top bar: it is {top['height']:.0f} px tall, not a bar")
    if width >= DESKTOP_WIDTH and top["rows"] > TOP_BAR_MAX_ROWS:
        failed.append(f"top bar: its {top['items']} items stand in {top['rows']} rows, not one row")
    return failed


def heading_rules(p: dict[str, Any]) -> list[str]:
    """Return the problems of the main heading: missing, smaller than other text, too little contrast."""
    heading = p.get("heading")
    if heading is None:
        return ["heading: no visible <h1>"]
    failed = []
    largest = p["largest"]
    if largest["size"] > heading["size"] + SLACK_PX / 2:
        failed.append(
            f'heading: {largest["tag"]} "{largest["text"]}" ({largest["size"]:.0f} px) is larger than '
            f"the main heading ({heading['size']:.0f} px)"
        )
    foreground = heading["fill"] if rgb(heading["fill"])[3] > 0 else heading["color"]
    if rgb(foreground)[3] == 0:
        return [*failed, "contrast: the main heading's text colour is transparent"]
    ratio = contrast(foreground, heading["background"])
    if ratio < MIN_HEADING_CONTRAST:
        failed.append(
            f"contrast: the main heading is {ratio:.2f}:1 ({foreground} on {heading['background']}), "
            f"under {MIN_HEADING_CONTRAST}:1"
        )
    return failed


def judge(shot: Shot) -> list[str]:
    """Return one line per failed rule of one page at one size."""
    p = shot.probe
    lines = [f"console: {error}" for error in shot.errors]
    if p:
        lines += [*stylesheet_rules(p), *layout_rules(p, shot.width), *heading_rules(p)]
    else:
        lines.append("load: the page could not be measured")
    return [f"{shot.path} {shot.width}x{shot.height} {line}" for line in lines]


def console_errors(events: list[dict[str, Any]]) -> list[str]:
    """Return the console errors, uncaught exceptions and failed requests among a page's events."""
    errors = []
    requests: dict[str, str] = {}
    for event in events:
        params = event.get("params", {})
        match event.get("method"):
            case "Network.requestWillBeSent":
                requests[params["requestId"]] = params["request"]["url"]
            case "Network.responseReceived" if params["response"]["status"] >= HTTP_ERROR:
                errors.append(
                    f"request {params['response']['url']} answered {params['response']['status']}"
                )
            case "Network.loadingFailed" if not params.get("canceled"):
                errors.append(
                    f"request {requests.get(params['requestId'], '?')} failed: {params.get('errorText')}"
                )
            case "Runtime.exceptionThrown":
                details = params["exceptionDetails"]
                text = (details.get("exception") or {}).get("description") or details.get("text")
                errors.append(f"uncaught: {str(text).splitlines()[0][:200]}")
            case "Runtime.consoleAPICalled" if params.get("type") in {"error", "assert"}:
                text = " ".join(
                    str(a.get("value", a.get("description", ""))) for a in params.get("args", [])
                )
                errors.append(f"console.error: {text[:200]}")
            # A failed request is reported once, from the network events above.
            case "Log.entryAdded" if params["entry"]["level"] in {"error"} and params["entry"].get(
                "source"
            ) not in {"network"}:
                errors.append(
                    f"{params['entry'].get('source')}: {params['entry'].get('text', '')[:200]}"
                )
    return list(dict.fromkeys(errors))


def render(chrome: Chrome, base: str, path: str, size: tuple[int, int], out: Path) -> Shot:
    """Load one page at one size, measure it and save a full-page screenshot."""
    width, height = size
    shot = Shot(path, width, height)
    target = chrome.send("Target.createTarget", {"url": "about:blank"})["targetId"]
    session = chrome.send("Target.attachToTarget", {"targetId": target, "flatten": True})[
        "sessionId"
    ]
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
                "mobile": width < PHONE_WIDTH,
            },
            session=session,
        )
        # The pages are judged against the dark tokens: the docs follow the browser's colour scheme, and a CI
        # browser prefers light. A stored palette choice from an earlier page must not leak in either.
        chrome.send(
            "Emulation.setEmulatedMedia",
            {"features": [{"name": "prefers-color-scheme", "value": "dark"}]},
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
            shot.errors.append(f"navigation to {url} failed: {answer['errorText']}")
            return shot
        if not chrome.wait_event(
            session, lambda e: e.get("method") in {"Page.loadEventFired"}, LOAD_TIMEOUT_S
        ):
            shot.errors.append(f"{url} did not finish loading in {LOAD_TIMEOUT_S:.0f} s")
        chrome.wait_event(
            session,
            lambda e: (
                (e.get("method"), e.get("params", {}).get("name"))
                in {("Page.lifecycleEvent", "networkIdle")}
            ),
            IDLE_TIMEOUT_S,
        )
        result = chrome.send(
            "Runtime.evaluate",
            {"expression": PROBE_JS, "awaitPromise": True, "returnByValue": True},
            session=session,
        )
        failure = result.get("exceptionDetails")
        if failure:
            shot.errors.append(f"the probe failed: {failure.get('text')}")
        else:
            shot.probe = result["result"]["value"]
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
                    "height": min(content["height"], SCREENSHOT_MAX_PX),
                    "scale": 1,
                },
            },
            session=session,
            timeout=60,
        )
        slug = path.strip("/").replace("/", "-") or "en"
        shot.screenshot = out / f"{slug}-{width}x{height}.png"
        shot.screenshot.write_bytes(base64.b64decode(image["data"]))
        shot.errors.extend(console_errors(chrome.events(session)))
    finally:
        with contextlib.suppress(RuntimeError):
            chrome.send("Target.closeTarget", {"targetId": target})
    return shot


def find_chrome(named: str | None) -> str | None:
    """Return the Chrome binary to use: the named one, ``$CHROME``, or the first known name on PATH."""
    for candidate in (named, os.environ.get("CHROME"), *CHROME_NAMES):
        if candidate and shutil.which(candidate):
            return shutil.which(candidate)
    return None


def free_port() -> int:
    """Return a TCP port that is free on the loopback interface now."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def listening(port: int, server: subprocess.Popen[bytes], timeout_s: float = 15) -> bool:
    """Wait until the local server accepts connections on the port; False when it exits or does not in time."""
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline and server.poll() is None:
        with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", port), timeout=1):
            return True
        time.sleep(0.1)
    return False


@contextlib.contextmanager
def served(target: str) -> Iterator[str]:
    """Yield the base URL of the target: a URL as given, a directory served on a free local port for the run."""
    if target.startswith(("http://", "https://")):
        yield target
        return
    directory = Path(target).resolve()
    if not (directory / "index.html").is_file():
        raise SystemExit(f"site_quality: {directory} has no index.html")
    port = free_port()
    server = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "http.server",
            str(port),
            "--bind",
            "127.0.0.1",
            "--directory",
            str(directory),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    base = f"http://127.0.0.1:{port}/"
    try:
        if not listening(port, server):
            raise SystemExit(f"site_quality: the local server on port {port} did not start")
        yield base
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait(timeout=10)


def fetch(url: str, timeout: float = 15) -> tuple[int, str]:
    """Return the status and text of a GET (no cache); status 0 when it fails."""
    request = urllib.request.Request(
        url, headers={"Cache-Control": "no-cache", "User-Agent": "site-quality-check"}
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as answer:
            return int(answer.status), answer.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as error:
        return int(error.code), ""
    except (urllib.error.URLError, OSError):
        return 0, ""


def wait_for_build(base: str, expected: str, timeout_s: float) -> bool:
    """Wait until ``<base>/build.txt`` names the expected build; False when it does not in time."""
    deadline = time.monotonic() + timeout_s
    while True:
        status, text = fetch(f"{base.rstrip('/')}/{BUILD_FILE}?t={int(time.time())}")
        if status == HTTP_OK and text.strip().split()[:1] == [expected]:
            return True
        if time.monotonic() > deadline:
            sys.stdout.write(
                f"the site still serves build {text.strip()[:60] or '(none)'}, not {expected}\n"
            )
            return False
        time.sleep(15)


def pages_of(base: str, chosen: list[str] | None) -> list[str]:
    """Return the pages to check: the chosen ones, else the front pages and the first inner page that answers."""
    if chosen:
        return chosen
    inner = next((p for p in INNER_PAGES if fetch(base.rstrip("/") + p)[0] == HTTP_OK), None)
    return [*FRONT_PAGES, *([inner] if inner else [])]


def started_chrome(binary: str, no_sandbox: bool, attempts: int = 3) -> Chrome:
    """Start Chrome and wait for its first answer; a start that stays silent is closed and tried again.

    A hosted runner sometimes starts Chrome without it ever answering on the pipe. Only the start is retried:
    once Chrome answers, every page is still rendered and judged by the same rules.
    """
    for attempt in range(1, attempts + 1):
        chrome = Chrome(binary, no_sandbox)
        try:
            chrome.send("Browser.getVersion", timeout=30)
            return chrome
        except RuntimeError as error:
            chrome.close()
            sys.stdout.write(f"Chrome start {attempt} of {attempts} failed: {error}\n")
            if attempt == attempts:
                raise
            time.sleep(5)
    raise AssertionError("unreachable")


def check_pages(
    chrome: Chrome, base: str, pages: list[str], out: Path, expect_build: str | None
) -> list[str]:
    """Render every page at every size with one Chrome, then close it; return the failed rules."""
    failed: list[str] = []
    try:
        chrome.send("Browser.getVersion", timeout=30)
        for path, size in [(path, size) for path in pages for size in VIEWPORTS]:
            shot = render(chrome, base, path, size, out)
            failed.extend(judge(shot))
            build = shot.probe.get("build", "") if shot.probe else ""
            where = f"{path} {size[0]}x{size[1]}"
            if expect_build and shot.probe and build != expect_build:
                failed.append(
                    f"{where} build: the page is build {build or '(none)'}, not {expect_build}"
                )
            sys.stdout.write(
                f"checked {where}{f' build {build}' if build else ''} -> {shot.screenshot}\n"
            )
    finally:
        chrome.close()
    return failed


def main(argv: list[str] | None = None) -> int:
    """Render the target's pages, print one line per failed rule; 0 when every rule passes."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("target", help="a built site directory or a public URL")
    parser.add_argument("--out", default="site-quality", help="the folder for the screenshots")
    parser.add_argument(
        "--page", action="append", help="a page path to check (repeatable); default: the four pages"
    )
    parser.add_argument(
        "--chrome", help="the Chrome binary (default: $CHROME or the first one on PATH)"
    )
    parser.add_argument(
        "--no-sandbox", action="store_true", help="run Chrome without its sandbox (CI containers)"
    )
    parser.add_argument(
        "--expect-build", help="first wait until <target>/build.txt names this build"
    )
    parser.add_argument(
        "--wait-minutes", type=float, default=15, help="how long --expect-build waits"
    )
    args = parser.parse_args(argv)
    binary = find_chrome(args.chrome)
    if binary is None:
        sys.stdout.write("site_quality: no Chrome found (set CHROME or --chrome)\n")
        return 2
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    with served(args.target) as base:
        if args.expect_build and not wait_for_build(
            base, args.expect_build, args.wait_minutes * 60
        ):
            return 1
        if fetch(base)[0] != HTTP_OK:
            sys.stdout.write(f"site_quality: {base} does not answer\n")
            return 2
        pages = pages_of(base, args.page)
        no_sandbox = args.no_sandbox or os.environ.get("CI", "").lower() in {"true", "1"}
        failed = check_pages(
            started_chrome(binary, no_sandbox), base, pages, out, args.expect_build
        )
    for line in failed:
        sys.stdout.write(f"FAIL {line}\n")
    sys.stdout.write(f"{len(pages)} pages x {len(VIEWPORTS)} sizes, {len(failed)} failed rules\n")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
