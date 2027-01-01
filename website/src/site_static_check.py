"""Static quality check of a built site: every class has a style rule in the stylesheets its page links.

The front page once went live with 24 of its 123 classes unstyled (their rules lived only in the old page's
``/style.css``, the new page linked only ``/next/next.css``), and every text check passed. This check reads each
built page, the stylesheets that page links (and its inline ``<style>``), and reports:

- a class used in the page that no selector of those stylesheets names (unless ``HOOK_CLASSES`` names it);
- an id that no selector names and nothing refers to (no ``href="#id"``, no ``for``/``aria-*`` reference, no
  mention in a script the page loads, not on a section, landmark or heading), unless ``HOOK_IDS`` names it;
- a linked stylesheet, script, icon or image (``src``, ``srcset``, ``href`` of a ``<link>``) that is not in the
  build;
- benchmark figures of hosted models without their visible disclosure, source or benchmark edition, by the rule of
  ``scripts/release_notes.py`` (also in a folder that ``--skip`` leaves out of the style check).

Run ``python website/src/site_static_check.py [SITE_DIR]`` (default: ``website/``); it prints one line per
problem and exits 1 when there is any. ``WebsiteBuilder`` runs it on the new pages before it makes them the front.
"""

from __future__ import annotations

import importlib.util
import re
import sys
from collections.abc import Iterable, Mapping
from html.parser import HTMLParser
from pathlib import Path
from typing import Final
from urllib.parse import urlsplit

SITE_DIR: Final[Path] = Path(__file__).resolve().parent.parent
RELEASE_NOTES: Final[Path] = SITE_DIR.parent / "scripts" / "release_notes.py"
# The source folders under website/ that are not published (docs.yml removes them before the upload).
SKIPPED_DIRS: Final[frozenset[str]] = frozenset({"src", "i18n"})
# Classes that carry no style on purpose; each one names why. A class is added here only with its reason.
HOOK_CLASSES: Final[dict[str, str]] = {}
# Ids that no rule, link, label or script names, kept on purpose; each one names why.
HOOK_IDS: Final[dict[str, str]] = {
    "demo": "fragment target of the old page's product mock (/#demo)",
    "hero": "fragment target of the old page's hero (/#hero)",
    "tab-fix": "tab panel of the old page's command box; copy.js switches the panels by class, the id names it",
    "tab-night": "tab panel of the old page's command box; copy.js switches the panels by class, the id names it",
    "tab-onboard": "tab panel of the old page's command box; copy.js switches the panels by class, the id names it",
    "docs-map-start": "fragment target of one column of the new page's docs map",
    "docs-map-use": "fragment target of one column of the new page's docs map",
    "docs-map-run": "fragment target of one column of the new page's docs map",
    "docs-map-build": "fragment target of one column of the new page's docs map",
}
# An id on one of these elements is a fragment target (a section, a landmark, a heading): it needs no rule.
# Elements whose text is kept (inline CSS and JS), and the <link> kinds and media elements that load a file.
INLINE_TAGS: Final[frozenset[str]] = frozenset({"style", "script"})
LOADED_LINKS: Final[frozenset[str]] = frozenset({"icon", "apple-touch-icon", "manifest", "preload"})
MEDIA_TAGS: Final[frozenset[str]] = frozenset({"img", "source", "video", "audio", "image"})
FRAGMENT_TAGS: Final[frozenset[str]] = frozenset(
    {
        "section",
        "header",
        "footer",
        "main",
        "nav",
        "article",
        "aside",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    }
)
SELECTOR_PRELUDE: Final[re.Pattern[str]] = re.compile(r"([^{};]+)\{")
CSS_COMMENT: Final[re.Pattern[str]] = re.compile(r"/\*.*?\*/", re.S)
CSS_IMPORT: Final[re.Pattern[str]] = re.compile(r"""@import\s+(?:url\()?\s*["']?([^"')\s;]+)""")
CSS_CLASS: Final[re.Pattern[str]] = re.compile(r"\.(-?[_a-zA-Z][\w-]*)")
CSS_ID: Final[re.Pattern[str]] = re.compile(r"#(-?[_a-zA-Z][\w-]*)")
# Attributes whose value names other elements by id.
ID_REFERENCES: Final[tuple[str, ...]] = (
    "for",
    "list",
    "aria-controls",
    "aria-labelledby",
    "aria-describedby",
    "aria-owns",
    "aria-activedescendant",
    "aria-details",
    "aria-errormessage",
    "aria-flowto",
)


# Elements whose text no reader sees, and those that start a new line of text.
UNSEEN_TAGS: Final[frozenset[str]] = frozenset({"title", "script", "style", "template", "noscript"})
# Elements that have no content and no end tag.
VOID_TAGS: Final[frozenset[str]] = frozenset(
    {
        "area",
        "base",
        "br",
        "col",
        "embed",
        "hr",
        "img",
        "input",
        "link",
        "meta",
        "param",
        "source",
        "track",
        "wbr",
    }
)
UNSEEN_ATTRS: Final[frozenset[str]] = frozenset({"hidden"})
UNSEEN_STYLE: Final[re.Pattern[str]] = re.compile(
    r"(?:^|;)(?:display:none|visibility:hidden)(?:!important)?(?=;|$)"
)
HEADING_TAG: Final[re.Pattern[str]] = re.compile(r"h[1-6]")
LINE_TAGS: Final[frozenset[str]] = frozenset(
    {
        "p",
        "div",
        "li",
        "dt",
        "dd",
        "section",
        "article",
        "aside",
        "figcaption",
        "blockquote",
        "pre",
        "table",
    }
)


class VisibleText(HTMLParser):
    """A page's visible text as Markdown lines: its headings, table rows and links."""

    def __init__(self) -> None:
        """Start with nothing collected."""
        super().__init__(convert_charrefs=True)
        self.language = "en"
        self.text = ""
        self._links: list[str] = []
        self._in_row = False
        self._unseen = ""
        self._depth = 0

    @property
    def unclosed(self) -> str:
        """The element that is not shown and has not ended yet, or an empty string."""
        return self._unseen

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        """Start a line, a row or a link; leave out an element that is not shown."""
        values = {name: value or "" for name, value in attrs}
        if self._unseen:
            self._depth += tag == self._unseen
            return
        style = re.sub(r"\s", "", values.get("style", "").lower())
        if tag in UNSEEN_TAGS or UNSEEN_ATTRS & values.keys() or UNSEEN_STYLE.search(style):
            if tag not in VOID_TAGS:
                self._unseen, self._depth = tag, 1
        elif tag in {"html"}:
            self.language = values.get("lang", "en").split("-")[0].lower()
        elif tag in {"tr"}:
            self.text, self._in_row = self.text + "\n| ", True
        elif tag in {"a"}:
            self._links.append(values.get("href", ""))
            self.text += " ["
        elif HEADING_TAG.fullmatch(tag):
            self.text += "\n# "
        elif tag in LINE_TAGS:
            self.text += " " if self._in_row else "\n"

    def handle_endtag(self, tag: str) -> None:
        """End what ``handle_starttag`` started."""
        if self._unseen:
            self._depth -= tag == self._unseen
            self._unseen = self._unseen if self._depth else ""
        elif tag in {"td", "th"}:
            self.text += " | "
        elif tag in {"tr"}:
            # No line end here: the white space up to the next row would be an empty line, which ends a table.
            self._in_row = False
        elif tag in {"a"} and self._links:
            self.text += f"]({self._links.pop()}) "
        elif tag in LINE_TAGS or HEADING_TAG.fullmatch(tag):
            self.text += " " if self._in_row else "\n"

    def handle_data(self, data: str) -> None:
        """Keep visible text, without the characters that mark a row, a heading or a code block."""
        if not self._unseen:
            self.text += re.sub(r"[\s|#`~]+", " ", data)


def check_hosted_figures(name: str, text: str) -> list[str]:
    """Return one line per hosted-model figure of a page that lacks its disclosure, source or edition.

    Args:
        name: The page, for the messages.
        text: The page's HTML.
    """
    spec = importlib.util.spec_from_file_location("release_notes", RELEASE_NOTES)
    if spec is None or spec.loader is None:
        raise ValueError(f"cannot load {RELEASE_NOTES}")
    notes = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(notes)
    page = VisibleText()
    page.feed(text)
    page.close()
    problems = notes.hosted_figure_problems(name, page.text, page.language)
    if page.unclosed:
        problems.append(
            f"{name}: hidden <{page.unclosed}> is never closed, so the text after it is not checked"
        )
    return problems


class PageScan(HTMLParser):
    """Collect what one page uses (classes, ids) and what it loads (stylesheets, scripts, images)."""

    def __init__(self) -> None:
        """Start with nothing collected."""
        super().__init__(convert_charrefs=True)
        self.classes: set[str] = set()
        self.ids: set[str] = set()
        self.referenced_ids: set[str] = set()
        self.stylesheets: list[str] = []
        self.scripts: list[str] = []
        self.resources: list[str] = []
        self.inline_css: list[str] = []
        self.inline_js: list[str] = []
        self._in: str = ""

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        """Record the classes, ids, id references and loaded files of one start tag."""
        values = {name: value or "" for name, value in attrs}
        self.classes.update(values.get("class", "").split())
        if values.get("id"):
            self.ids.add(values["id"])
            if tag in FRAGMENT_TAGS:
                self.referenced_ids.add(values["id"])
        href = values.get("href", "")
        if href.startswith("#") and len(href) > 1:
            self.referenced_ids.add(href[1:])
        for name in ID_REFERENCES:
            self.referenced_ids.update(values.get(name, "").split())
        self._record_loads(tag, values)
        self._in = tag if tag in INLINE_TAGS else ""

    def _record_loads(self, tag: str, values: dict[str, str]) -> None:
        """Record the stylesheets, scripts and other files one start tag loads."""
        rel = set(values.get("rel", "").lower().split())
        if tag in {"link"} and rel & {"stylesheet"}:
            self.stylesheets.append(values.get("href", ""))
        elif tag in {"link"} and rel & LOADED_LINKS:
            self.resources.append(values.get("href", ""))
        if tag in {"script"} and values.get("src"):
            self.scripts.append(values["src"])
        if tag in MEDIA_TAGS:
            self.resources.extend(values[name] for name in ("src", "poster") if values.get(name))
            self.resources.extend(
                item.split()[0] for item in values.get("srcset", "").split(",") if item.strip()
            )

    def handle_endtag(self, tag: str) -> None:
        """Leave a ``<style>`` or ``<script>`` element."""
        self._in = ""

    def handle_data(self, data: str) -> None:
        """Keep the text of inline styles and scripts."""
        if self._in:
            (self.inline_css if self._in in {"style"} else self.inline_js).append(data)


def local_path(site: Path, page: Path, url: str) -> Path | None:
    """Return the file a same-site URL names in the build, or None for an external or data URL.

    Args:
        site: The site's root directory.
        page: The page the URL appears in (relative URLs resolve against its folder).
        url: The URL as written.
    """
    parts = urlsplit(url)
    if parts.scheme or parts.netloc or not parts.path:
        return None
    target = (
        site / parts.path.lstrip("/") if parts.path.startswith("/") else page.parent / parts.path
    )
    if parts.path.endswith("/") or target.is_dir():
        target = target / "index.html"
    return target


def selector_names(css: str) -> tuple[set[str], set[str]]:
    """Return the class names and the ids that the selectors of a stylesheet name."""
    preludes = " ".join(SELECTOR_PRELUDE.findall(CSS_COMMENT.sub("", css)))
    preludes = re.sub(r'"[^"]*"|\'[^\']*\'', "", preludes)
    return set(CSS_CLASS.findall(preludes)), set(CSS_ID.findall(preludes))


def read_stylesheet(site: Path, path: Path, seen: set[Path]) -> str:
    """Return a stylesheet's text with the stylesheets it ``@import``s appended."""
    if path in seen or not path.is_file():
        return ""
    seen.add(path)
    text = path.read_text(encoding="utf-8", errors="replace")
    for url in CSS_IMPORT.findall(CSS_COMMENT.sub("", text)):
        target = local_path(site, path, url)
        if target is not None:
            text += "\n" + read_stylesheet(site, target, seen)
    return text


def built_pages(site: Path) -> list[Path]:
    """Return every published HTML page of a built site, in a stable order."""
    return sorted(
        path
        for path in site.rglob("*.html")
        if not SKIPPED_DIRS & set(path.relative_to(site).parts[:1])
    )


def linked_text(
    site: Path, page: Path, urls: list[str], overlay: Mapping[str, str], *, stylesheets: bool
) -> tuple[str, list[str]]:
    """Return the joined text of a page's linked stylesheets or scripts, and the URLs missing from the build.

    Args:
        site: The site's root directory.
        page: The page that links them.
        urls: The ``href``s or ``src``s as written.
        overlay: Files not written yet, by their site path: their text.
        stylesheets: True for stylesheets (their ``@import``s are followed).
    """
    text, missing, seen = "", [], set()
    for url in urls:
        target = local_path(site, page, url)
        if target is None:
            continue
        if url in overlay:
            text += "\n" + overlay[url]
        elif not target.is_file():
            missing.append(url)
        elif stylesheets:
            text += "\n" + read_stylesheet(site, target, seen)
        else:
            text += "\n" + target.read_text(encoding="utf-8", errors="replace")
    return text, missing


def check_page(
    site: Path, page: Path, text: str | None = None, overlay: Mapping[str, str] | None = None
) -> list[str]:
    """Return one line per problem of one built page.

    Args:
        site: The site's root directory.
        page: The page's file (under ``site``).
        text: The page's HTML when it is not written yet; read from ``page`` when None.
        overlay: Files not written yet, by their site path (``/next/next.css``): their text.
    """
    overlay = overlay or {}
    text = page.read_text(encoding="utf-8", errors="replace") if text is None else text
    scan = PageScan()
    scan.feed(text)
    name = page.relative_to(site).as_posix()
    css, missing = linked_text(site, page, scan.stylesheets, overlay, stylesheets=True)
    js, missing_js = linked_text(site, page, scan.scripts, overlay, stylesheets=False)
    css = "".join(scan.inline_css) + css
    js = "".join(scan.inline_js) + js
    problems = [f"{name}: linked stylesheet {url} is not in the build" for url in missing]
    problems += [f"{name}: linked script {url} is not in the build" for url in missing_js]
    for url in scan.resources:
        target = local_path(site, page, url)
        if target is not None and not target.is_file():
            problems.append(f"{name}: linked file {url} is not in the build")
    styled_classes, styled_ids = selector_names(css)
    unstyled = sorted(scan.classes - styled_classes - HOOK_CLASSES.keys())
    if unstyled:
        problems.append(
            f"{name}: {len(unstyled)} of {len(scan.classes)} classes have no rule in "
            f"{', '.join(scan.stylesheets) or 'no stylesheet'}: {' '.join(unstyled)}"
        )
    loose_ids = sorted(
        ident
        for ident in scan.ids - styled_ids - scan.referenced_ids - HOOK_IDS.keys()
        if not re.search(rf"""["'#]{re.escape(ident)}\b""", js)
    )
    if loose_ids:
        problems.append(
            f"{name}: {len(loose_ids)} ids have no rule, link, label or script use: {' '.join(loose_ids)}"
        )
    return problems + check_hosted_figures(name, text)


def check_site(site: Path, pages: Iterable[Path] | None = None) -> list[str]:
    """Return one line per problem over the built pages of a site (all of them by default).

    Args:
        site: The site's root directory.
        pages: The pages to check; every published page when None.
    """
    problems: list[str] = []
    for page in built_pages(site) if pages is None else pages:
        problems.extend(check_page(site, page))
    return problems


def main(argv: list[str]) -> int:
    """Check the site directory named on the command line (``website/`` by default).

    ``--skip DIR`` (repeatable) leaves out a top-level folder, such as the MkDocs ``docs/`` of an assembled site;
    its pages are still checked for hosted-model figures.
    """
    skip: set[str] = set()
    rest = []
    words = iter(argv)
    for word in words:
        if word in {"--skip"}:
            skip.add(next(words, ""))
        else:
            rest.append(word)
    site = Path(rest[0]).resolve() if rest else SITE_DIR
    pages = [page for page in built_pages(site) if page.relative_to(site).parts[0] not in skip]
    problems = check_site(site, pages)
    for page in sorted(set(built_pages(site)) - set(pages)):
        text = page.read_text(encoding="utf-8", errors="replace")
        problems.extend(check_hosted_figures(page.relative_to(site).as_posix(), text))
    for line in problems:
        sys.stdout.write(f"FAIL {line}\n")
    sys.stdout.write(f"{len(pages)} pages checked, {len(problems)} problems\n")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
