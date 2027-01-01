"""Build the one-page website once per language from a template and one JSON file per language.

``website/src/index.template.html`` holds the markup; ``website/i18n/<code>.json`` holds every visible
string of one language (HTML allowed in the values); ``website/src/languages.json`` lists the languages
in menu order. The English page is written to ``website/index.html`` and, as ``/en/``, to
``website/en/index.html``; every other language goes to ``website/<code>/index.html``.

Run ``python website/src/website_builder.py`` (a test checks that the committed pages are current).
Law 10.15: ``README.md`` closely matches the built English front page
(``website/src/site_readme_check.py``); change the README in the same landing as any front-page change.
"""

from __future__ import annotations

import hashlib
import html
import importlib.util
import json
import os
import re
import shutil
import sys
from pathlib import Path
from typing import Any, Final

WEBSITE_DIR: Final[Path] = Path(__file__).resolve().parent.parent
SITE_URL: Final[str] = "https://ragon.dreamference.ai"
# The MkDocs documentation is served under this path (see .github/workflows/docs.yml).
DOCS_PATH: Final[str] = "/docs/"
# specs/DREAMFERENCE_AEO.md §5.2: crawlers named in robots.txt groups of their own.
NAMED_CRAWLERS: Final[tuple[str, ...]] = (
    "OAI-SearchBot",
    "GPTBot",
    "ChatGPT-User",
    "ClaudeBot",
    "Claude-SearchBot",
    "Claude-User",
    "PerplexityBot",
    "Perplexity-User",
    "Googlebot",
    "Google-Extended",
    "Applebot",
    "Applebot-Extended",
    "Amazonbot",
    "Amzn-SearchBot",
    "MistralAI-User",
    "DuckAssistBot",
    "CCBot",
)
DEFAULT_LANGUAGE: Final[str] = "en"
# /.well-known/security.txt (RFC 9116): where to report a vulnerability. The date is fixed so the committed file
# is stable; tests/test_site_security_txt.py fails 60 days before it, and a new date is at most a year ahead.
SECURITY_EMAIL: Final[str] = "security@dreamference.ai"
SECURITY_REPORT_URL: Final[str] = "https://github.com/dreamference/ragon/security/advisories/new"
SECURITY_POLICY_URL: Final[str] = "https://github.com/dreamference/ragon/blob/main/SECURITY.md"
SECURITY_TXT_EXPIRES: Final[str] = "2027-12-23T00:00:00Z"
SECURITY_TXT_PATH: Final[str] = ".well-known/security.txt"
STRING_PLACEHOLDER: Final[re.Pattern[str]] = re.compile(r"\{\{([a-z0-9_.-]+)\}\}")
# The new front page is built into ``website/next/`` only when this environment variable is "1" (default off).
NEXT_SWITCH: Final[str] = "WEBSITE_NEXT"
# The front page that the root and the /<code>/ pages are written from: "old" (the current page) or "next" (the
# new page, written at the root and at /<code>/, the old page at /old/<code>/). The WEBSITE_FRONT environment
# variable overrides FRONT_DEFAULT; the switch to the new page is this one constant plus the rebuilt pages.
FRONT_SWITCH: Final[str] = "WEBSITE_FRONT"
FRONT_DEFAULT: Final[str] = "next"
FRONT_OLD: Final[str] = "old"
FRONT_NEXT: Final[str] = "next"
OLD_DIR: Final[str] = "old"
# The new page's sources link to its own folder (/next/); when it is the front page, those links name the root.
# The next.css and next.js assets keep their /next/ paths.
NEXT_LINK: Final[re.Pattern[str]] = re.compile(r"/next/(?!(?:next|assist[a-z-]*)\.(?:css|js|html)\b)")
NEXT_DIR: Final[str] = "next"
SWITCH_ON: Final[str] = "1"
# The new page: its sources are under ``website/src/next/``, its strings under ``website/i18n/next/<section>/``.
NEXT_SRC_DIR: Final[Path] = WEBSITE_DIR / "src" / "next"
RELEASE_FILE: Final[Path] = WEBSITE_DIR / "src" / "release.txt"
RELEASE_TAG: Final[re.Pattern[str]] = re.compile(r"v\d+\.\d+\.\d+(?:\.\d+)?")
# The repository's star count, one integer on one line. The docs workflow rewrites it from the GitHub API before
# it builds (every run, release and daily), so the visitor's browser never asks anyone for it.
STARS_FILE: Final[Path] = WEBSITE_DIR / "src" / "stars.txt"
# Up to this many stars the count is written in full; above it, as 1.2k.
STARS_WRITTEN_IN_FULL: Final[int] = 999
NEXT_I18N_DIR: Final[Path] = WEBSITE_DIR / "i18n" / "next"
# The privacy page: its template is ``next/privacy.html``; it is built at ``next/<code>/privacy/index.html``.
PRIVACY_TEMPLATE: Final[Path] = NEXT_SRC_DIR / "privacy.html"
PRIVACY_SLUG: Final[str] = "privacy"
# The cookie build switch (``WEBSITE_COOKIES=1``, default off). With it off, ``consent.js`` is not built into next.js.
COOKIES_SWITCH: Final[str] = "WEBSITE_COOKIES"
# The "Ask Ragon" panel (docs/dev/site-assistant.md): off unless the switch is set; the service is not public.
ASSIST_SWITCH: Final[str] = "WEBSITE_ASSISTANT"
ASSIST_URL_VARIABLE: Final[str] = "WEBSITE_ASSISTANT_URL"
ASSIST_FILES: Final[tuple[str, str]] = ("assist-open.css", "assist-open.js", "assist.css", "assist.js")
# Fetched on the first click only, so not part of what a page loads.
ASSIST_LAZY: Final[tuple[str, str]] = ("assist.css", "assist.js")
COOKIE_SCRIPT: Final[str] = "consent.js"
SECTION_TOKEN: Final[re.Pattern[str]] = re.compile(r"\[\[section:([a-z-]+)\]\]")
CSS_COMMENT_OR_STRING: Final[re.Pattern[str]] = re.compile(
    r'("(?:[^"\\\n]|\\.)*"|\'(?:[^\'\\\n]|\\.)*\')|/\*.*?\*/', re.DOTALL
)
SCRIPT_OVER_LINES: Final[re.Pattern[str]] = re.compile(r"`|/\*|\\$", re.MULTILINE)
FIT_TABLE_FILE: Final[Path] = WEBSITE_DIR.parent / "release" / "fit-table.json"
FIT_CMD_UNIX: Final[str] = (
    "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh"
)
FIT_CMD_WINDOWS: Final[str] = (
    "irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 | iex"
)
FIT_FAMILY_NAMES: Final[dict[str, str]] = {
    "nvidia-gb10": "NVIDIA DGX Spark",
    "apple-m5": "Apple M5",
    "apple-silicon": "Apple M2, M3 and M4",
    "amd-gfx1151": "AMD Ryzen AI Max+ 395",
}
# A new page with next.css, next.js and every /assets/ or /demo/ file it references must stay under this many bytes.
# 305 KB (was 200 KB, 230 KB, 250 KB, 270 KB, 290 KB): 280 KB for the page with the companies band, the makers' logos
# and the fit-check table in Devanagari, Bengali and Telugu, whose letters take three UTF-8 bytes each, and 25 KB for
# the picture of the desktop app.
SIZE_BUDGET_BYTES: Final[int] = 305 * 1024
# The one place the company support address is written; the band's mail link and visible text take it.
COMPANIES_EMAIL: Final[str] = "enterprise@dreamference.ai"
# The prices and the nodes Business covers: the band, the For companies page and the README state these
# (the support terms on the company site keep the same figures). Strings write ``[[companies_month]]``,
# ``[[companies_price]]`` (Business by the year), ``[[companies_enterprise_price]]`` and ``[[companies_nodes]]``.
COMPANIES_MONTH_USD: Final[int] = 5_000
COMPANIES_PRICE_USD: Final[int] = 12 * COMPANIES_MONTH_USD
COMPANIES_ENTERPRISE_MONTH_USD: Final[int] = 10_000
COMPANIES_ENTERPRISE_PRICE_USD: Final[int] = 12 * COMPANIES_ENTERPRISE_MONTH_USD
COMPANIES_NODES: Final[int] = 40
# The third-party certification the trust section says is under way; the owner will name it. While empty the
# page shows the generic sentence (string ``companies.page_certification``) alone.
CERTIFICATION_NAME: Final[str] = ""
COMPANIES_SLUG: Final[str] = "companies"
# How a language groups thousands in a yearly price; the others use a comma. A space would let a
# right-to-left page show the two groups reversed.
THOUSANDS_SEPARATORS: Final[dict[str, str]] = {
    "de": ".",
    "es": ".",
    "fr": "\u00a0",
    "id": ".",
    "pt": ".",
    "ru": "\u00a0",
    "tr": ".",
    "vi": ".",
}
COMPANIES_TEMPLATE: Final[Path] = NEXT_SRC_DIR / "companies.html"
COMPANIES_FEATURES: Final[Path] = WEBSITE_DIR / "src" / "company_features.json"
ASSET_REFERENCE: Final[re.Pattern[str]] = re.compile(r"/copy\.js\b|/(?:assets|demo)/[^\s\"'<>()]+")
# The share image: the PNG rendered from ``assets/og/main.svg`` (committed, so the build writes no extra file
# beside the old pages); the old ``/assets/og.png`` stays the link while that PNG is missing.
OG_SVG: Final[Path] = WEBSITE_DIR / "assets" / "og" / "main.svg"
OG_PNG: Final[Path] = WEBSITE_DIR / "assets" / "og" / "main.png"
OG_RENDERED_PATH: Final[str] = "/assets/og/main.png"
OG_FALLBACK_PATH: Final[str] = "/assets/og.png"
RIGHT_TO_LEFT: Final[str] = "rtl"
# The build stamp of an assembled site (``--stamp``): this file at the site root names the build.
BUILD_FILE: Final[str] = "build.txt"
BUILD_META: Final[re.Pattern[str]] = re.compile(r'<meta name="build"')
BUILD_NAME: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9._-]{1,80}")
# The static style check the new page must pass before it becomes the front page (see ``check_front_styles``).
STATIC_CHECK: Final[Path] = WEBSITE_DIR / "src" / "site_static_check.py"
NUMBERS_CHECK: Final[Path] = WEBSITE_DIR / "src" / "site_numbers.py"
FACTS_FILE: Final[Path] = WEBSITE_DIR.parent / "docs" / "facts.json"
BRAND_MANIFEST: Final[Path] = WEBSITE_DIR / "src" / "brand-assets.json"
ATTRIBUTE_KEY_PREFIXES: Final[tuple[str, ...]] = ("meta.", "ui.", "companies.page_description", "assist.ui_")

GLOBE_ICON: Final[str] = (
    '<svg class="ico" viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" '
    'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">'
    '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/></svg>'
)
THEME_ICONS: Final[str] = (
    '<svg class="ico ico-system" viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" '
    'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">'
    '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>'
    '<svg class="ico ico-light" viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" '
    'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">'
    '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2'
    'M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>'
    '<svg class="ico ico-dark" viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" '
    'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">'
    '<path d="M21 13.5A9 9 0 1 1 10.5 3a7 7 0 0 0 10.5 10.5z"/></svg>'
)


class WebsiteBuilder:
    """Render ``index.template.html`` for each language and write the pages under ``website/``."""

    @classmethod
    def languages(cls) -> list[dict[str, Any]]:
        """Return the language list, in menu order.

        Returns:
            One dict per language with ``code``, ``name``, ``dir`` and ``locale`` (and ``html`` when the
            ``lang`` attribute differs from the code).
        """
        return json.loads((WEBSITE_DIR / "src" / "languages.json").read_text(encoding="utf-8"))

    @classmethod
    def strings(cls, code: str) -> dict[str, str]:
        """Load one language's strings.

        Args:
            code: The language code, such as ``"es"``.

        Returns:
            The key to string mapping from ``website/i18n/<code>.json``.
        """
        return json.loads((WEBSITE_DIR / "i18n" / f"{code}.json").read_text(encoding="utf-8"))

    @classmethod
    def page_path(cls, code: str) -> str:
        """Return the URL path of a language's page.

        Args:
            code: The language code.

        Returns:
            ``/`` for the default language, ``/<code>/`` otherwise.
        """
        return "/" if code == DEFAULT_LANGUAGE else f"/{code}/"

    @classmethod
    def html_lang(cls, language: dict[str, Any]) -> str:
        """Return the BCP 47 tag for the ``lang`` and ``hreflang`` attributes."""
        return str(language.get("html", language["code"]))

    @classmethod
    def alternates(cls, languages: list[dict[str, Any]], tail: str = "") -> str:
        """Build the ``hreflang`` alternate links shared by every page.

        Args:
            languages: The language list.
            tail: A path appended to each language's folder, such as ``"companies/"``.

        Returns:
            One ``<link rel="alternate">`` per language plus ``x-default``.
        """
        lines = [
            f'<link rel="alternate" hreflang="{cls.html_lang(lang)}" href="{SITE_URL}{f"/{lang['code']}/{tail}" if tail else cls.page_path(lang["code"])}">'
            for lang in languages
        ]
        lines.append(f'<link rel="alternate" hreflang="x-default" href="{SITE_URL}/{f"en/{tail}" if tail else ""}">')
        return "\n".join(lines)

    @classmethod
    def controls(
        cls, current: dict[str, Any], languages: list[dict[str, Any]], ui: dict[str, str]
    ) -> str:
        """Build the header's language menu and theme button.

        Args:
            current: The language being rendered.
            languages: The language list.
            ui: The current language's strings (``ui.*`` keys are used).

        Returns:
            The HTML of the ``div.controls`` element.
        """
        esc = html.escape
        items = []
        for lang in languages:
            code = lang["code"]
            direction = ' dir="rtl"' if lang["dir"] == RIGHT_TO_LEFT else ""
            here = ' aria-current="true"' if code == current["code"] else ""
            items.append(
                f'<li><a href="{cls.page_path(code) if code != DEFAULT_LANGUAGE else "/en/"}" '
                f'hreflang="{cls.html_lang(lang)}" lang="{cls.html_lang(lang)}"{direction} data-lang="{code}"{here}>'
                f"{esc(lang['name'])}</a></li>"
            )
        label = esc(ui["ui.language"], quote=True)
        theme = esc(ui["ui.theme"], quote=True)
        return (
            '<div class="controls">'
            f'<details class="lang"><summary aria-label="{label}" title="{label}">{GLOBE_ICON}'
            f'<span class="cur">{esc(current["name"])}</span><span class="cc">{esc(current["code"])}</span></summary>'
            f"<ul>{''.join(items)}</ul></details>"
            f'<button class="theme" type="button" hidden data-mode="system" aria-label="{theme}" title="{theme}" '
            f'data-theme-label="{theme}" data-label-system="{esc(ui["ui.theme_system"], quote=True)}" '
            f'data-label-light="{esc(ui["ui.theme_light"], quote=True)}" '
            f'data-label-dark="{esc(ui["ui.theme_dark"], quote=True)}">{THEME_ICONS}'
            f'<span class="tl">{esc(ui["ui.theme_system"])}</span></button>'
            "</div>"
        )

    @classmethod
    def render(
        cls, language: dict[str, Any], languages: list[dict[str, Any]], is_root: bool = False
    ) -> str:
        """Render one page.

        Args:
            language: The language to render.
            languages: The language list.
            is_root: True for the site root, which alone may redirect to a remembered language.

        Returns:
            The page HTML.

        Raises:
            KeyError: When the template names a string the language file does not have.
        """
        code = language["code"]
        strings = cls.strings(code)
        template = (WEBSITE_DIR / "src" / "index.template.html").read_text(encoding="utf-8")

        def substitute(match: re.Match[str]) -> str:
            key = match.group(1)
            value = strings[key]
            return (
                html.escape(value, quote=True) if key.startswith(ATTRIBUTE_KEY_PREFIXES) else value
            )

        text = STRING_PLACEHOLDER.sub(substitute, template)
        canonical = f"{SITE_URL}{cls.page_path(code)}"
        root_attributes = (
            ' data-root="1" data-langs="' + ",".join(lang["code"] for lang in languages) + '"'
        )
        values = {
            "[[lang]]": cls.html_lang(language),
            "[[dir]]": language["dir"],
            "[[canonical]]": canonical,
            "[[og_locale]]": language["locale"],
            "[[alternates]]": cls.alternates(languages),
            "[[controls]]": cls.controls(language, languages, strings),
            "[[root]]": root_attributes if is_root else "",
            "[[home]]": "#",
        }
        for token, value in values.items():
            text = text.replace(token, value)
        return text

    @classmethod
    def front(cls) -> str:
        """Return the front page the root and the language pages are written from: ``old`` or ``next``.

        Raises:
            ValueError: When ``WEBSITE_FRONT`` names neither front page.
        """
        value = os.environ.get(FRONT_SWITCH, "") or FRONT_DEFAULT
        if value not in {FRONT_OLD, FRONT_NEXT}:
            raise ValueError(
                f"{FRONT_SWITCH} must be {FRONT_OLD!r} or {FRONT_NEXT!r}, not {value!r}"
            )
        return value

    @classmethod
    def next_enabled(cls) -> bool:
        """Return True when the new-page switch (``WEBSITE_NEXT=1``) is on; it is off by default."""
        return os.environ.get(NEXT_SWITCH, "") == SWITCH_ON

    @classmethod
    def merge_strings(cls, sources: list[tuple[str, dict[str, str]]]) -> dict[str, str]:
        """Merge string files, refusing a key that two of them define.

        Args:
            sources: ``(name, values)`` pairs; the name appears in the error.

        Returns:
            One mapping of every key to its value.

        Raises:
            ValueError: When a key is defined in two sources; the message names the key.
        """
        merged: dict[str, str] = {}
        origin: dict[str, str] = {}
        for name, values in sources:
            for key, value in values.items():
                if key in merged:
                    raise ValueError(
                        f"string key {key!r} is defined twice: in {origin[key]} and in {name}"
                    )
                merged[key] = value
                origin[key] = name
        return merged

    @classmethod
    def next_strings(cls, code: str) -> dict[str, str]:
        """Return the strings of the new page: the old language file plus every ``i18n/next/<section>/<code>.json``.

        A section without a file for ``code`` takes its English strings, so every language builds.

        Args:
            code: The language code.

        Returns:
            The merged key to string mapping.
        """
        sources = [(f"i18n/{code}.json", cls.strings(code))]
        for section_dir in sorted(p for p in NEXT_I18N_DIR.iterdir() if p.is_dir()):
            english = json.loads(
                (section_dir / f"{DEFAULT_LANGUAGE}.json").read_text(encoding="utf-8")
            )
            # English copy awaiting translation participates in the same locale override.
            pending = NEXT_SRC_DIR / "pending" / f"{section_dir.name}.json"
            if pending.is_file():
                english = json.loads(pending.read_text(encoding="utf-8")) | english
            own = section_dir / f"{code}.json"
            if own.exists():
                english.update(json.loads(own.read_text(encoding="utf-8")))
            sources.append((f"i18n/next/{section_dir.name}/{code}.json", english))
        return cls.merge_strings(sources)

    @classmethod
    def cookies_enabled(cls) -> bool:
        """Return True when the cookie switch (``WEBSITE_COOKIES=1``) is on; it is off by default."""
        return os.environ.get(COOKIES_SWITCH, "") == SWITCH_ON

    @classmethod
    def assist_enabled(cls) -> bool:
        """Return True when the assistant switch (``WEBSITE_ASSISTANT=1``) is on; it is off by default."""
        return os.environ.get(ASSIST_SWITCH, "") == SWITCH_ON

    @classmethod
    def assist_insert(cls, page: str, template: str, before: str) -> str:
        """Return the page with one of the assistant's templates before ``before``, when the panel is on.

        Args:
            page: The page template.
            template: The file under ``src/next/assist``; ``button.html`` also adds the CSS and the loader.
            before: The closing tag the template goes in front of.

        Returns:
            The page template, unchanged when the switch is off.
        """
        if not cls.assist_enabled():
            return page
        extra = (NEXT_SRC_DIR / "assist" / template).read_text(encoding="utf-8")
        if template == "button.html":
            head = (
                '<link rel="stylesheet" href="/next/assist-open.css">\n'
                '<script src="/next/assist-open.js" defer></script>\n</head>'
            )
            page = page.replace("</head>", head, 1)
        return page.replace(before, extra + before, 1)

    @classmethod
    def assist_assets(cls) -> dict[str, str]:
        """Return the panel's own files by name, empty when the switch is off."""
        if not cls.assist_enabled():
            return {}
        source = NEXT_SRC_DIR / "assist"
        return {
            name: (cls.compact_css if name.endswith(".css") else cls.compact_js)(
                (source / name.removeprefix("assist-")).read_text(encoding="utf-8")
            )
            for name in ASSIST_FILES
        }

    @classmethod
    def assist_panels(
        cls, next_dir: Path, languages: list[dict[str, Any]]
    ) -> list[tuple[Path, str]]:
        """Return each language's panel fragment and its path, empty when the switch is off."""
        if not cls.assist_enabled():
            return []
        template = (NEXT_SRC_DIR / "assist" / "panel.html").read_text(encoding="utf-8")
        return [
            (
                next_dir / f"assist-{language['code']}.html",
                cls.fill_page(template, language, languages, cls.page_path(language["code"])),
            )
            for language in languages
        ]

    @classmethod
    def write_assist(cls, next_dir: Path, assets: dict[str, str]) -> list[Path]:
        """Write the panel's files into ``next_dir``; with the switch off, remove a preview's leftovers.

        Args:
            next_dir: The built ``next/`` directory.
            assets: The files by name, from ``assist_assets``.

        Returns:
            The paths written.
        """
        written = []
        if not assets:
            for path in next_dir.glob("assist-*.html"):
                path.unlink()
        for name in ASSIST_FILES:
            path = next_dir / name
            if name in assets:
                path.write_text(assets[name], encoding="utf-8", newline="\n")
                written.append(path)
            else:
                path.unlink(missing_ok=True)
        return written

    @classmethod
    def concat_files(cls, directory: Path, suffix: str, skip: frozenset[str] = frozenset()) -> str:
        """Join every ``*<suffix>`` file of a directory, in name order.

        Args:
            directory: The directory to read.
            suffix: The file suffix, such as ``".css"``.
            skip: File names to leave out.

        Returns:
            The files' texts, one after another, ending in a newline.
        """
        parts = [
            p.read_text(encoding="utf-8").rstrip("\n")
            for p in sorted(directory.glob(f"*{suffix}"))
            if p.name not in skip
        ]
        return "\n".join(parts) + "\n"

    @staticmethod
    def compact_css(css: str) -> str:
        """Leave comments, indentation and blank lines out of a shipped stylesheet: they count against the budget.

        Args:
            css: The stylesheet's text.

        Returns:
            The text with every string literal as written, one line per line that is left.
        """
        text = CSS_COMMENT_OR_STRING.sub(lambda match: match.group(1) or "", css)
        lines = (line.strip() for line in text.splitlines())
        return "".join(f"{line}\n" for line in lines if line)

    @staticmethod
    def compact_js(script: str) -> str:
        """Leave comment lines, indentation and blank lines out of a shipped script; line ends stay.

        Args:
            script: The script's text.

        Returns:
            The text, one line per line that is left.

        Raises:
            ValueError: When it holds what may run over several lines (a template, a block comment, a string that
                goes on in the next line): there a line's start can be text.
        """
        if SCRIPT_OVER_LINES.search(script):
            raise ValueError("a template, block comment or continued string cannot be compacted")
        lines = (line.strip() for line in script.splitlines())
        return "".join(f"{line}\n" for line in lines if line and not line.startswith("//"))

    @classmethod
    def render_next(cls, language: dict[str, Any], languages: list[dict[str, Any]]) -> str:
        """Render one page of the new front page from ``website/src/next/page.html``.

        Each ``[[section:<id>]]`` token is replaced by ``sections/<id>.html``; then the strings are filled in.

        Args:
            language: The language to render.
            languages: The language list.

        Returns:
            The page HTML.

        Raises:
            KeyError: When the page uses string keys this language has no value for; the message names the
                language and lists every missing key, not just the first.
        """
        page = cls.expand_sections(NEXT_SRC_DIR / "page.html")
        page = cls.assist_insert(page, "button.html", "</body>")
        return cls.fill_page(page, language, languages, cls.page_path(language["code"]))

    @classmethod
    def expand_sections(cls, template: Path) -> str:
        """Return a template with each ``[[section:<id>]]`` token replaced by ``sections/<id>.html``."""
        return SECTION_TOKEN.sub(
            lambda m: (
                (NEXT_SRC_DIR / "sections" / f"{m.group(1)}.html")
                .read_text(encoding="utf-8")
                .rstrip("\n")
            ),
            template.read_text(encoding="utf-8"),
        )

    @classmethod
    def companies_path(cls, code: str) -> str:
        """Return the URL path of a language's For companies page when the new page is the front page."""
        return f"/{code}/{COMPANIES_SLUG}/"

    @classmethod
    def render_companies(
        cls, language: dict[str, Any], languages: list[dict[str, Any]], path: str | None = None
    ) -> str:
        """Render the For companies page of one language from ``website/src/next/companies.html``.

        Args:
            language: The language to render.
            languages: The language list.
            path: The URL path of the page for its canonical link; defaults to the ``next/`` layout's path.

        Returns:
            The page HTML.

        Raises:
            KeyError: When the page uses string keys this language has no value for.
        """
        if path is None:
            path = f"/next/{language['code']}/{COMPANIES_SLUG}/"
        page = cls.expand_sections(COMPANIES_TEMPLATE)
        page = page.replace("[[companies:features]]", cls.feature_rows())
        strings = cls.next_strings(language["code"])
        certification = strings["companies.page_certification"]
        if CERTIFICATION_NAME:
            certification += f" (<bdi>{html.escape(CERTIFICATION_NAME)}</bdi>)"
        page = page.replace("[[certification]]", certification)
        return cls.fill_page(page, language, languages, path, COMPANIES_SLUG)

    @classmethod
    def feature_rows(cls) -> str:
        """Build the feature table's bodies from ``company_features.json``, with string placeholders.

        Returns:
            One ``<tbody>`` per group; a planned row carries the release it comes from.
        """
        data = json.loads(COMPANIES_FEATURES.read_text(encoding="utf-8"))
        icon = (
            '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" '
            'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" role="img" '
            'aria-label="{{companies.page_yes}}"><path d="M20 6 9 17l-5-5"/></svg>'
        )
        bodies = []
        for group in data["groups"]:
            rows = [
                f'<tr class="cp-group"><th colspan="4" scope="colgroup">{{{{companies.page_group_{group["id"]}}}}}</th></tr>'
            ]
            for row in group["rows"]:
                release = row.get("release")
                marker = ""
                if release:
                    marker = f' <span class="cp-from" data-release="{release}">{{{{companies.page_from}}}}</span>'
                cells = "".join(
                    f"<td>{icon}</td>"
                    if included
                    else '<td><span aria-label="{{companies.page_no}}" role="img">&ndash;</span></td>'
                    for included in row["plans"]
                )
                rows.append(
                    f'<tr data-feature="{row["id"]}"><th scope="row">{{{{companies.page_f_{row["id"]}}}}}{marker}</th>{cells}</tr>'
                )
            bodies.append("<tbody>\n" + "\n".join(rows) + "\n</tbody>")
        return "\n".join(bodies)

    @classmethod
    def privacy_path(cls, code: str) -> str:
        """Return the URL path of a language's privacy page when the new page is the front page."""
        return f"/{code}/{PRIVACY_SLUG}/"

    @classmethod
    def render_privacy(
        cls, language: dict[str, Any], languages: list[dict[str, Any]], path: str | None = None
    ) -> str:
        """Render the privacy page of one language from ``website/src/next/privacy.html``.

        Args:
            language: The language to render.
            languages: The language list.
            path: The URL path of the page for its canonical link; defaults to the ``next/`` layout's path.

        Returns:
            The page HTML.

        Raises:
            KeyError: When the page uses string keys this language has no value for.
        """
        page = PRIVACY_TEMPLATE.read_text(encoding="utf-8")
        page = cls.assist_insert(page, "privacy.html", "</main>")
        if path is None:
            path = f"{cls.page_path(language['code'])}{PRIVACY_SLUG}/"
        return cls.fill_page(page, language, languages, path, PRIVACY_SLUG)

    @classmethod
    def front_links(cls, text: str) -> str:
        r"""Point the new page's links at the site root: ``/next/<path>`` becomes ``/<path>``.

        The next.css and next.js assets keep their ``/next/`` paths. The escaped ``\\/next\\/`` of a regular
        expression in next.js is rewritten too.

        Args:
            text: A built page or the concatenated next.js.

        Returns:
            The text with the links rewritten.
        """
        return NEXT_LINK.sub("/", text).replace(r"\/next\/", r"\/")

    @classmethod
    def build_front(cls, out_dir: Path = WEBSITE_DIR) -> list[Path]:
        """Write the new page as the front page: the root, every ``/<code>/``, and each privacy page.

        The old page goes to ``<out_dir>/old/<code>/``, unlinked from the new pages and left out of the sitemap.
        The sitemap lists the new pages and the privacy pages.

        Args:
            out_dir: The directory to write into; defaults to ``website/``.

        Returns:
            The paths written.

        Raises:
            KeyError: When a page uses string keys a language has no value for (see ``fill_page``).
            ValueError: When a page is over the size budget (see ``check_size_budget``).
        """
        languages = cls.languages()
        next_dir = out_dir / NEXT_DIR
        css_text = cls.compact_css(cls.concat_files(NEXT_SRC_DIR / "css", ".css"))
        skip = frozenset() if cls.cookies_enabled() else frozenset({COOKIE_SCRIPT})
        js_text = cls.front_links(cls.concat_files(NEXT_SRC_DIR / "js", ".js", skip))
        fresh: list[tuple[Path, str]] = []
        old: list[tuple[Path, str]] = []
        for language in languages:
            code = language["code"]
            text = cls.front_links(cls.render_next(language, languages))
            targets = [out_dir / code / "index.html"]
            if code == DEFAULT_LANGUAGE:
                targets.append(out_dir / "index.html")
            fresh.extend((path, text) for path in targets)
            privacy = cls.render_privacy(language, languages, cls.privacy_path(code))
            fresh.append((out_dir / code / PRIVACY_SLUG / "index.html", cls.front_links(privacy)))
            companies = cls.render_companies(language, languages, cls.companies_path(code))
            fresh.append((out_dir / code / COMPANIES_SLUG / "index.html", cls.front_links(companies)))
            old.append((out_dir / OLD_DIR / code / "index.html", cls.render(language, languages)))
            if code == DEFAULT_LANGUAGE:
                # /old/ is the old English page (not the old root, whose redirect would lead to the new pages).
                old.append((out_dir / OLD_DIR / "index.html", cls.render(language, languages)))
        assist = cls.assist_assets()
        for path, text in fresh:
            counted = text + "".join(v for k, v in assist.items() if k not in ASSIST_LAZY)
            cls.check_size_budget(path, counted, out_dir, shared=(css_text, js_text))
        cls.check_front_styles(out_dir, fresh, css_text, js_text)
        next_dir.mkdir(parents=True, exist_ok=True)
        css, js = next_dir / "next.css", next_dir / "next.js"
        css.write_text(css_text, encoding="utf-8", newline="\n")
        js.write_text(js_text, encoding="utf-8", newline="\n")
        written = [css, js, *cls.write_assist(next_dir, assist)]
        panels = [(p, cls.front_links(t)) for p, t in cls.assist_panels(next_dir, languages)]
        for path, text in [*fresh, *old, *panels]:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8", newline="\n")
            written.append(path)
        (out_dir / "sitemap.xml").write_text(
            cls.sitemap(languages, privacy=True), encoding="utf-8", newline="\n"
        )
        (out_dir / "robots.txt").write_text(cls.robots(), encoding="utf-8", newline="\n")
        written.append(cls.write_security_txt(out_dir))
        return [*written, out_dir / "sitemap.xml", out_dir / "robots.txt"]

    @classmethod
    def check_front_styles(
        cls, out_dir: Path, pages: list[tuple[Path, str]], css_text: str, js_text: str
    ) -> None:
        """Refuse to write the new page as the site's front page when a class of it has no rule in next.css.

        Runs the static check (``site_static_check.py``) on the rendered pages with the concatenated next.css and
        next.js. It refuses when ``FRONT_DEFAULT`` is the new page or the pages are written into ``website/``
        itself; a ``WEBSITE_FRONT=next`` build into another directory (a preview) only prints the problems.

        Args:
            out_dir: The directory the pages are written into.
            pages: The rendered pages: their output paths and texts.
            css_text: The concatenated next.css.
            js_text: The concatenated next.js.

        Raises:
            ValueError: When the check finds problems and the build would make the new page the front page.
        """
        spec = importlib.util.spec_from_file_location("site_static_check", STATIC_CHECK)
        if spec is None or spec.loader is None:
            raise ValueError(f"cannot load {STATIC_CHECK}")
        check = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(check)
        overlay = {f"/{NEXT_DIR}/next.css": css_text, f"/{NEXT_DIR}/next.js": js_text}
        overlay.update({f"/{NEXT_DIR}/{name}": text for name, text in cls.assist_assets().items()})
        problems = []
        for path, text in pages:
            page = WEBSITE_DIR / path.relative_to(out_dir)
            problems.extend(check.check_page(WEBSITE_DIR, page, text, overlay))
        if not problems:
            return
        if FRONT_DEFAULT == FRONT_NEXT or out_dir.resolve() == WEBSITE_DIR:
            raise ValueError(
                "the new page cannot be the front page; the static style check fails:\n"
                + "\n".join(problems)
            )
        for line in problems:
            sys.stderr.write(f"warning: {line}\n")

    @classmethod
    def _fit_os_label(
        cls, row: dict[str, Any], families: dict[str, dict[str, Any]], strings: dict[str, str]
    ) -> str:
        """Return the OS text for one fit table row.

        Args:
            row: One row of the fit table.
            families: Chip families keyed by id.
            strings: The language's strings.

        Returns:
            The OS label: translated ``fc.os.any`` for ``"any"``, ``macOS N.M+`` when the
            family declares ``min_os``, otherwise ``Linux``, ``macOS`` or ``Windows``.
        """
        os_name = str(row.get("os", ""))
        if os_name == "any":
            return strings["fc.os.any"]
        min_os = families.get(row["family"], {}).get("min_os")
        if os_name == "macos" and isinstance(min_os, str) and min_os:
            return f"macOS {min_os}+"
        return {"linux": "Linux", "macos": "macOS", "windows": "Windows"}.get(os_name, os_name)

    @classmethod
    def _fit_value_cell(cls, cell: dict[str, Any], strings: dict[str, str], unit: str = "") -> str:
        """Return the HTML for one measured or estimated value cell.

        Args:
            cell: A dict with ``value`` and ``kind`` (``"M"`` or ``"E"``).
            strings: The language's strings.
            unit: Optional unit suffix, such as ``"tok/s"``.

        Returns:
            The escaped value, optional unit, and translated measured/estimated badge.
        """
        value = cell["value"]
        num = str(int(value)) if isinstance(value, float) and value.is_integer() else str(value)
        val_text = html.escape(f"{num} {unit}" if unit else num)
        kind = cell.get("kind", "")
        if kind == "M":
            badge = f' <span class="fit-kind">{html.escape(strings["fc.measured"])}</span>'
        elif kind == "E":
            badge = f' <span class="fit-kind fit-est">{html.escape(strings["fc.estimated"])}</span>'
        else:
            badge = ""
        return f'<span class="fit-val">{val_text}</span>{badge}'

    @staticmethod
    def _fit_row_dates(row: dict[str, Any]) -> str:
        """Return the sorted unique ``YYYY-MM-DD`` source dates referenced by a fit row."""
        date_re = re.compile(r"\d{4}-\d{2}-\d{2}")
        texts: list[str] = [row["source"]] if isinstance(row.get("source"), str) else []
        for name in ("read_tps", "write_tps", "first_token_2k_s", "conversations"):
            cell = row.get(name)
            if isinstance(cell, dict):
                texts.extend(v for k in ("source", "base") if isinstance((v := cell.get(k)), str))
        compare = row.get("compare")
        if isinstance(compare, dict):
            texts.extend(v for k in ("date", "source") if isinstance((v := compare.get(k)), str))
        found = {match for item in texts for match in date_re.findall(item)}
        return ", ".join(sorted(found))

    @classmethod
    def fit_rows(cls, strings: dict[str, str]) -> str:
        """Render the body rows of the fit table from ``release/fit-table.json``.

        Args:
            strings: The language's strings.

        Returns:
            One ``<tr>`` per row of ``release/fit-table.json``.
        """
        table = json.loads(FIT_TABLE_FILE.read_text(encoding="utf-8"))
        families = {fam["id"]: fam for fam in table.get("families", [])}
        unit = strings.get("benchmarks.unit", "tok/s")
        na_html = f'<span class="fit-na">{html.escape(strings["fc.not_measured"])}</span>'
        rows_html: list[str] = []
        for row in table["rows"]:
            if row["tier"] != "client" and not any(
                key in row for key in ("read_tps", "write_tps", "conversations")
            ):
                continue  # a machine with no recorded figure is left out, never shown as "not measured yet"
            family_id = str(row["family"])
            family_label = FIT_FAMILY_NAMES.get(family_id, family_id)
            os_label = cls._fit_os_label(row, families, strings)
            tier = strings[f"fc.tier.{row['tier']}"]
            machine_cell = (
                f'<span class="fit-chip">{html.escape(family_label)}</span>'
                f'<span class="fit-meta">{row["memory_gb"]} GB &middot; {html.escape(os_label)}</span>'
            )
            compare_note = (
                f'<p class="fit-note">{html.escape(strings[row["compare"]["key"]])}</p>'
                if "compare" in row
                else ""
            )
            if row["tier"] == "client":
                read_cell = write_cell = conv_cell = "&mdash;"
            else:
                read_cell = (
                    cls._fit_value_cell(row["read_tps"], strings, unit)
                    if "read_tps" in row
                    else na_html
                )
                write_cell = (
                    cls._fit_value_cell(row["write_tps"], strings, unit)
                    if "write_tps" in row
                    else na_html
                )
                conv_cell = (
                    cls._fit_value_cell(row["conversations"], strings)
                    if "conversations" in row
                    else na_html
                )
                default_sessions = row.get("conversations", {}).get("default_without_paging")
                if default_sessions is not None:
                    default_label = html.escape(strings["fc.by_default"])
                    paging_label = html.escape(strings["fc.with_paging"])
                    conv_cell = (
                        f'<span class="fit-val">{default_sessions}</span> {default_label}, '
                        f"{conv_cell} {paging_label}"
                    )
            dates = html.escape(cls._fit_row_dates(row)) or "&mdash;"
            rows_html.append(
                f"<tr>"
                f'<th scope="row">{machine_cell}{compare_note}</th>'
                f'<td class="fit-tier">{html.escape(tier)}</td>'
                f"<td>{read_cell}</td>"
                f"<td>{write_cell}</td>"
                f"<td>{conv_cell}</td>"
                f'<td class="fit-source">{dates}</td>'
                f"</tr>"
            )
        return "".join(rows_html)

    @classmethod
    def fit_values(cls, strings: dict[str, str]) -> dict[str, str]:
        """Return the fit tokens of a page: the table rows and the two check commands.

        Args:
            strings: The language's strings.

        Returns:
            A mapping of the three fit tokens to their HTML values.
        """
        return {
            "[[fit:rows]]": cls.fit_rows(strings),
            "[[fit:cmd_unix]]": html.escape(FIT_CMD_UNIX),
            "[[fit:cmd_windows]]": html.escape(FIT_CMD_WINDOWS),
        }

    @classmethod
    def lang_menu(
        cls, current: dict[str, Any], languages: list[dict[str, Any]], label: str, tail: str = ""
    ) -> str:
        """Build the top bar's language switcher of the new page: plain links, no script needed.

        Args:
            current: The language being rendered.
            languages: The language list, in menu order.
            label: The translated word for "Language", used for the accessible name.
            tail: A path appended to each language's folder, such as ``"privacy/"``.

        Returns:
            A ``<details>`` whose summary shows the current language's own name and whose list links to
            every language's page (``/next/<code>/``, rewritten to ``/<code>/`` for the front page).
        """
        esc = html.escape
        items = []
        for lang in languages:
            code = lang["code"]
            direction = ' dir="rtl"' if lang["dir"] == RIGHT_TO_LEFT else ""
            here = ' aria-current="true"' if code == current["code"] else ""
            items.append(
                f'<a href="/next/{code}/{tail}" hreflang="{cls.html_lang(lang)}" lang="{cls.html_lang(lang)}"'
                f"{direction}{here}>{esc(lang['name'])}</a>"
            )
        name = esc(current["name"])
        accessible = esc(f"{label}: {current['name']}", quote=True)
        direction = ' dir="rtl"' if current["dir"] == RIGHT_TO_LEFT else ""
        return (
            '<details class="top-menu top-langmenu">'
            f'<summary class="top-btn top-langbtn" aria-label="{accessible}"><span{direction}>{name}</span></summary>'
            f'<div class="top-menu-list top-lang-list" role="group" aria-label="{esc(label, quote=True)}">'
            f"{''.join(items)}</div></details>"
        )

    @classmethod
    def fill_page(
        cls,
        page: str,
        language: dict[str, Any],
        languages: list[dict[str, Any]],
        path: str,
        slug: str = "",
    ) -> str:
        """Fill the string keys and the head tokens of a page of the new front page.

        Args:
            page: The page text, sections already expanded.
            language: The language to render.
            languages: The language list.
            path: The URL path of the page, used for its canonical link.
            slug: The page's folder inside a language's folder; empty for the front page. Its language links
                and alternates point at the same page in other languages, its section links at the front page.

        Returns:
            The page HTML.

        Raises:
            KeyError: When the page uses string keys this language has no value for; the message names the
                language and lists every missing key, not just the first.
        """
        code = language["code"]
        strings = cls.next_strings(code)
        used = sorted({match.group(1) for match in STRING_PLACEHOLDER.finditer(page)})
        missing = [key for key in used if key not in strings]
        if missing:
            raise KeyError(f"language {code} has no value for string key(s): {', '.join(missing)}")

        def substitute(match: re.Match[str]) -> str:
            key = match.group(1)
            value = strings[key]
            return (
                html.escape(value, quote=True) if key.startswith(ATTRIBUTE_KEY_PREFIXES) else value
            )

        text = STRING_PLACEHOLDER.sub(substitute, page)
        text = re.sub(
            r'(data-release="([0-9.]+)">[^<]*?)\[\[v\]\]', r"\1<bdi>\2</bdi>", text
        )
        # Links between the new pages are written under /next/; front_links moves them to the site root.
        home = f"/next/{code}/" if slug else ""
        separator = THOUSANDS_SEPARATORS.get(code, ",")
        tail = f"{slug}/" if slug else ""
        assist_url = os.environ.get(ASSIST_URL_VARIABLE, "") or "/assist"
        values = {
            "[[lang]]": cls.html_lang(language),
            "[[lang_code]]": code,
            "[[assist_url]]": html.escape(assist_url, quote=True),
            "[[dir]]": language["dir"],
            "[[canonical]]": f"{SITE_URL}{path}",
            "[[og_image]]": f"{SITE_URL}{cls.og_image_path()}",
            "[[alternates]]": cls.alternates(languages, tail),
            "[[langmenu]]": cls.lang_menu(
                language, languages, strings.get("top.lang_label", "Language"), tail
            ),
            "[[langmenu_privacy]]": cls.lang_menu(
                language, languages, strings.get("top.lang_label", "Language"), f"{PRIVACY_SLUG}/"
            ),
        }
        values["[[machines_logos]]"] = cls.brand_strip() if "[[machines_logos]]" in text else ""
        values["[[editor_marks]]"] = cls.editor_marks() if "[[editor_marks]]" in text else ""
        values["[[companies_email]]"] = COMPANIES_EMAIL
        for name, amount in (
            ("month", COMPANIES_MONTH_USD),
            ("price", COMPANIES_PRICE_USD),
            ("enterprise_month", COMPANIES_ENTERPRISE_MONTH_USD),
            ("enterprise_price", COMPANIES_ENTERPRISE_PRICE_USD),
            ("nodes", COMPANIES_NODES),
        ):
            values[f"[[companies_{name}]]"] = f"{amount:,}".replace(",", separator)
        values["[[companies_path]]"] = f"/next/{code}/{COMPANIES_SLUG}/"
        values["[[privacy_path]]"] = f"/next/{code}/{PRIVACY_SLUG}/"
        values["[[home]]"] = home
        values["[[release]]"] = cls.latest_release()
        values["[[stars]]"] = cls.star_badge()
        if "[[fit:rows]]" in text:
            values.update(cls.fit_values(strings))
        for token, value in values.items():
            text = text.replace(token, value)
        return text

    @classmethod
    def latest_release(cls) -> str:
        """Return the latest release tag the front page names, such as ``v0.9.9``.

        The tag is the one line of ``website/src/release.txt``; the docs workflow rewrites that file from the
        latest published release before it builds, so the page follows each release.

        Returns:
            The tag.

        Raises:
            ValueError: When the file does not hold a plain ``vX.Y.Z`` tag.
        """
        tag = RELEASE_FILE.read_text(encoding="utf-8").strip()
        if not RELEASE_TAG.fullmatch(tag):
            raise ValueError(f"{RELEASE_FILE} must hold a tag like v0.9.9 or v0.9.9.1, not {tag!r}")
        return tag

    @classmethod
    def star_count(cls) -> int:
        """Return the repository's star count from ``website/src/stars.txt``.

        Returns:
            The count; 0 when the file is missing.

        Raises:
            ValueError: When the file does not hold one non-negative integer.
        """
        if not STARS_FILE.is_file():
            return 0
        text = STARS_FILE.read_text(encoding="utf-8").strip()
        if not text.isascii() or not text.isdigit():
            raise ValueError(f"{STARS_FILE} must hold one whole number, not {text!r}")
        return int(text)

    @staticmethod
    def format_stars(count: int) -> str:
        """Write a star count the short way: ``41``, ``999``, ``1k``, ``1.2k``, ``12.3k``.

        Args:
            count: The star count.

        Returns:
            The count as shown; thousands are cut, not rounded, to one decimal (1999 is ``1.9k``).
        """
        if count <= STARS_WRITTEN_IN_FULL:
            return str(count)
        tenths = count // 100
        whole, tenth = divmod(tenths, 10)
        return f"{whole}k" if tenth == 0 else f"{whole}.{tenth}k"

    @classmethod
    def star_badge(cls) -> str:
        """Return the count as the element the GitHub button and the Star button carry, empty before the first star."""
        count = cls.star_count()
        if count < 1:
            return ""
        return f'<span class="star-count">{cls.format_stars(count)}</span>'

    @classmethod
    def brand_strip(cls) -> str:
        """Return the maker logos of the platform strip: one list item per manifest mark that has its file.

        A mark with no file is left out entirely (never a text stand-in). A file that is missing or whose sha256
        differs from the manifest stops the build.

        Returns:
            The ``<li>`` items, one per line.

        Raises:
            ValueError: When a mark names a file that is missing or whose hash differs from the manifest.
        """
        marks = json.loads(BRAND_MANIFEST.read_text(encoding="utf-8"))["marks"]
        items = []
        for mark in marks:
            if not mark.get("file") or "front-page" not in mark.get("surfaces", []):
                continue
            path = WEBSITE_DIR / mark["file"]
            if not path.is_file():
                raise ValueError(f"brand mark {mark['id']}: file {mark['file']} is missing")
            if hashlib.sha256(path.read_bytes()).hexdigest() != mark["sha256"]:
                raise ValueError(
                    f"brand mark {mark['id']}: {mark['file']} does not match its sha256"
                )
            height = int(mark["render_height_px"])
            width = round(height * mark["width"] / mark["height"])
            logo_class = "maker-logo maker-logo-dark" if mark.get("ground") == "dark" else "maker-logo"
            items.append(
                f'<li class="maker"><img class="{logo_class}" src="/{mark["file"]}" alt="{html.escape(mark["name"])}" '
                f'width="{width}" height="{height}"></li>'
            )
        return "\n".join(items)

    @classmethod
    def editor_marks(cls) -> str:
        """Return the JetBrains logo of the editor section: a link to the brand's site, one file per colour scheme.

        The light file shows on the light theme and the white one on the dark theme (CSS picks by ``data-theme``).
        Both files are checked against the manifest hash; a mismatch stops the build.

        Returns:
            The ``<ul>`` with the logo and the brand's attribution line.

        Raises:
            ValueError: When a file is missing or its sha256 differs from the manifest.
        """
        marks = {
            m["id"]: m for m in json.loads(BRAND_MANIFEST.read_text(encoding="utf-8"))["marks"]
        }
        mark = marks["jetbrains"]
        imgs = []
        for key, cls_name in (("file", "mark-light"), ("file_dark", "mark-dark")):
            path = WEBSITE_DIR / mark[key]
            digest = mark["sha256" if key == "file" else "sha256_dark"]
            if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
                raise ValueError(
                    f"brand mark jetbrains: {mark[key]} is missing or does not match its sha256"
                )
            height = int(mark["render_height_px"])
            width = round(height * mark["width"] / mark["height"])
            imgs.append(
                f'<img class="{cls_name}" src="/{mark[key]}" alt="JetBrains" '
                f'width="{width}" height="{height}">'
            )
        return (
            '<div class="integration-mark"><a href="https://www.jetbrains.com/" rel="noopener">'
            + "".join(imgs)
            + "</a><small>Copyright &copy; 2026 JetBrains s.r.o. JetBrains and the JetBrains logo are trademarks "
            "of JetBrains s.r.o.</small></div>"
        )

    @classmethod
    def og_image_path(cls) -> str:
        """Return the share image the new page links: the rendered PNG, or the old PNG while that one is missing."""
        return OG_RENDERED_PATH if OG_PNG.is_file() else OG_FALLBACK_PATH

    @classmethod
    def build_next(cls, out_dir: Path = WEBSITE_DIR) -> list[Path]:
        """Write the new front page beside the old one, under ``<out_dir>/next/``.

        Writes ``next.css`` and ``next.js`` (the concatenated sources) and one ``index.html`` per language,
        the English one also at ``next/index.html``. Nothing outside ``next/`` is written, and the old pages
        do not link to it.

        Args:
            out_dir: The site directory; defaults to ``website/``.

        Returns:
            The paths written.
        """
        languages = cls.languages()
        next_dir = out_dir / NEXT_DIR
        next_dir.mkdir(parents=True, exist_ok=True)
        css_text = cls.compact_css(cls.concat_files(NEXT_SRC_DIR / "css", ".css"))
        skip = frozenset() if cls.cookies_enabled() else frozenset({COOKIE_SCRIPT})
        js_text = cls.concat_files(NEXT_SRC_DIR / "js", ".js", skip)
        css = next_dir / "next.css"
        js = next_dir / "next.js"
        written = [css, js]
        pages: list[tuple[Path, str]] = []
        for language in languages:
            code = language["code"]
            targets = [next_dir / code / "index.html"]
            if code == DEFAULT_LANGUAGE:
                targets.append(next_dir / "index.html")
            pages.extend((path, cls.render_next(language, languages)) for path in targets)
            pages.append(
                (
                    next_dir / code / PRIVACY_SLUG / "index.html",
                    cls.render_privacy(language, languages),
                )
            )
            pages.append(
                (
                    next_dir / code / COMPANIES_SLUG / "index.html",
                    cls.render_companies(language, languages),
                )
            )
        assist = cls.assist_assets()
        for path, text in pages:
            counted = text + "".join(v for k, v in assist.items() if k not in ASSIST_LAZY)
            cls.check_size_budget(path, counted, out_dir, shared=(css_text, js_text))
        written.extend(cls.write_assist(next_dir, assist))
        pages_and_panels = [*pages, *cls.assist_panels(next_dir, languages)]
        css.write_text(css_text, encoding="utf-8", newline="\n")
        js.write_text(js_text, encoding="utf-8", newline="\n")
        for path, text in pages_and_panels:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8", newline="\n")
            written.append(path)
        return written

    @classmethod
    def check_size_budget(
        cls, path: Path, text: str, out_dir: Path, shared: tuple[str, str]
    ) -> None:
        """Fail when one new page with its shared files and referenced assets is over the size budget.

        Counts the page, its shared CSS and scripts (including copy.js), and each ``/assets/`` or ``/demo/`` file the
        page, the CSS or the JS references (once per file, when it exists under ``out_dir``).

        Args:
            path: The page's output path; named in the error.
            text: The rendered page.
            out_dir: The site directory the asset paths are resolved against.
            shared: The concatenated ``next.css`` and ``next.js`` texts.

        Raises:
            ValueError: When the total is over ``SIZE_BUDGET_BYTES``; the message names the page and its size.
        """
        css_text, js_text = shared
        refs = set()
        for source in (text, css_text, js_text):
            refs.update(ASSET_REFERENCE.findall(source))
        # The share image is fetched by link previews, not loaded with the page.
        refs.difference_update({OG_RENDERED_PATH, OG_FALLBACK_PATH})
        size = sum(len(source.encode("utf-8")) for source in (text, css_text, js_text))
        for ref in refs:
            asset = out_dir / ref.lstrip("/")
            if asset.is_file():
                size += asset.stat().st_size
        if size > SIZE_BUDGET_BYTES:
            raise ValueError(
                f"{path.relative_to(out_dir).as_posix()} with its assets is {size} bytes "
                f"({size / 1024:.1f} KB), over the {SIZE_BUDGET_BYTES}-byte budget ({SIZE_BUDGET_BYTES // 1024} KB)"
            )

    @classmethod
    def check_numbers(cls) -> None:
        """Fail the build on a site number without a source, or older than its release (R66).

        Raises:
            ValueError: Naming each number.
        """
        spec = importlib.util.spec_from_file_location("site_numbers", NUMBERS_CHECK)
        if spec is None or spec.loader is None:
            raise ValueError(f"cannot load {NUMBERS_CHECK}")
        numbers = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(numbers)
        found = numbers.check(FACTS_FILE, RELEASE_FILE)
        if found:
            raise ValueError("site numbers need a source and their release:\n" + "\n".join(found))

    @classmethod
    def build(cls, out_dir: Path = WEBSITE_DIR) -> list[Path]:
        """Write every page; also ``next/`` when the new-page switch is on.

        With ``WEBSITE_FRONT=next`` (or ``FRONT_DEFAULT`` set to ``next``) the new page is written instead.

        Args:
            out_dir: The directory to write into; defaults to ``website/``.

        Returns:
            The paths written.
        """
        cls.check_numbers()
        if cls.front() == FRONT_NEXT:
            return cls.build_front(out_dir)
        languages = cls.languages()
        written = []
        for language in languages:
            code = language["code"]
            targets = [(out_dir / code / "index.html", False)]
            if code == DEFAULT_LANGUAGE:
                targets.append((out_dir / "index.html", True))
            for path, is_root in targets:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(
                    cls.render(language, languages, is_root), encoding="utf-8", newline="\n"
                )
                written.append(path)
        (out_dir / "sitemap.xml").write_text(cls.sitemap(languages), encoding="utf-8", newline="\n")
        (out_dir / "robots.txt").write_text(cls.robots(), encoding="utf-8", newline="\n")
        if cls.next_enabled():
            written.extend(cls.build_next(out_dir))
        written.append(cls.write_security_txt(out_dir))
        return [*written, out_dir / "sitemap.xml", out_dir / "robots.txt"]

    @classmethod
    def security_txt(cls) -> str:
        """Build ``/.well-known/security.txt`` (RFC 9116): contacts in order of preference, policy and expiry.

        Returns:
            The security.txt text.
        """
        return (
            f"Contact: {SECURITY_REPORT_URL}\n"
            f"Contact: mailto:{SECURITY_EMAIL}\n"
            f"Expires: {SECURITY_TXT_EXPIRES}\n"
            f"Policy: {SECURITY_POLICY_URL}\n"
            "Preferred-Languages: en\n"
            f"Canonical: {SITE_URL}/{SECURITY_TXT_PATH}\n"
        )

    @classmethod
    def write_security_txt(cls, out_dir: Path) -> Path:
        """Write ``security.txt`` under ``out_dir``'s ``.well-known/`` and return its path."""
        path = out_dir / SECURITY_TXT_PATH
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(cls.security_txt(), encoding="utf-8", newline="\n")
        return path

    @classmethod
    def sitemap(cls, languages: list[dict[str, Any]], privacy: bool = False) -> str:
        """Build ``sitemap.xml``: the front page of every language, and with ``privacy`` its privacy page.

        Args:
            languages: The language list.
            privacy: True to list each language's privacy page too.

        Returns:
            The sitemap XML, one ``<url>`` per page.
        """
        paths = [cls.page_path(lang["code"]) for lang in languages]
        if privacy:
            paths += [cls.privacy_path(lang["code"]) for lang in languages]
            paths += [cls.companies_path(lang["code"]) for lang in languages]
        urls = "".join(f"  <url><loc>{SITE_URL}{path}</loc></url>\n" for path in paths)
        return (
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
            f"{urls}</urlset>\n"
        )

    @classmethod
    def robots(cls) -> str:
        """Build ``robots.txt``: every crawler may fetch everything; both sitemaps are named.

        Each crawler of ``NAMED_CRAWLERS`` gets a group of its own after the catch-all one.

        Returns:
            The robots.txt text.
        """
        groups = "".join(f"User-agent: {agent}\nAllow: /\n\n" for agent in ("*", *NAMED_CRAWLERS))
        return (
            groups + f"Sitemap: {SITE_URL}/sitemap.xml\nSitemap: {SITE_URL}{DOCS_PATH}sitemap.xml\n"
        )

    @classmethod
    def stamp(cls, site: Path, build: str) -> list[Path]:
        """Stamp an assembled site with its build: ``<site>/build.txt`` and a ``<meta name="build">`` in each page.

        Runs in the publish workflow on the copy it uploads (the committed pages stay unstamped); the check after
        the deploy waits until the public site serves this build before it renders it.

        Args:
            site: The assembled site directory.
            build: The build's name (the commit it was built from).

        Returns:
            The pages stamped.

        Raises:
            ValueError: When the build name is not a plain token (letters, digits, ``.``, ``_``, ``-``).
        """
        if not BUILD_NAME.fullmatch(build):
            raise ValueError(f"build name {build!r} must be letters, digits, '.', '_' or '-'")
        (site / BUILD_FILE).write_text(f"{build}\n", encoding="utf-8", newline="\n")
        meta = f'<meta name="build" content="{build}">'
        stamped = []
        for page in sorted(site.rglob("*.html")):
            text = page.read_text(encoding="utf-8")
            head = re.search(r"<head(?:\s[^>]*)?>", text, re.I)
            if head is None or BUILD_META.search(text):
                continue
            page.write_text(
                text[: head.end()] + meta + text[head.end() :], encoding="utf-8", newline="\n"
            )
            stamped.append(page)
        return stamped

    @classmethod
    def stale_language_dirs(cls) -> list[Path]:
        """Return generated language folders that no longer match ``languages.json``."""
        known = {lang["code"] for lang in cls.languages()}
        return [
            p
            for p in WEBSITE_DIR.iterdir()
            if p.is_dir()
            and (p / "index.html").exists()
            and p.name not in known
            and p.name not in {"src", "i18n", NEXT_DIR}
        ]


def main(argv: list[str] | None = None) -> int:
    """Rebuild the pages; remove folders of languages that were dropped.

    ``--stamp BUILD DIR`` instead stamps an assembled site (see ``WebsiteBuilder.stamp``).
    """
    args = sys.argv[1:] if argv is None else argv
    if args[:1] == ["--stamp"]:
        if len(args[1:]) != len(("BUILD", "SITE_DIR")):
            sys.stderr.write("usage: website_builder.py --stamp BUILD SITE_DIR\n")
            return 2
        _, build, site = args
        pages = WebsiteBuilder.stamp(Path(site), build)
        sys.stdout.write(f"stamped {len(pages)} pages and {BUILD_FILE} with build {build}\n")
        return 0
    for stale in WebsiteBuilder.stale_language_dirs():
        shutil.rmtree(stale)
    for path in WebsiteBuilder.build():
        sys.stdout.write(f"{path.relative_to(WEBSITE_DIR.parent)}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
