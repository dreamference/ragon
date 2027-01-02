"""Check that ``README.md`` closely matches the built English front page (law 10.15).

Compares ``README.md`` against the rendered English front page in six dimensions:
section order, headings (including multi-column grid headers and FAQ questions),
the text of every table heading and of every command block or terminal panel, numbers and
button targets.
``ALLOWLIST`` names the few front-page constructs that GitHub Markdown cannot carry
directly, plus the repository's required tail sections.

Run ``python website/src/site_readme_check.py [REPO_ROOT]`` (default: the checkout root);
it prints one line per mismatch and exits 1 when any mismatch is found.
"""

from __future__ import annotations

import html
import importlib.util
import re
import sys
from dataclasses import dataclass, field
from html.parser import HTMLParser
from pathlib import Path
from types import ModuleType
from typing import Final

SITE_URL: Final[str] = "https://ragon.dreamference.ai"
H2_LEVEL: Final[int] = 2
CODE_TAG: Final[str] = "code"
# The front-page section whose terminal panels are README's "Terminal agent" block.
TERMINAL_SECTION = "surfaces"
MIN_REASON_WORDS: Final[int] = 4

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
IGNORED_TAGS: Final[frozenset[str]] = frozenset({"head", "script", "style", "template", "svg"})
HEADING_TAGS: Final[frozenset[str]] = frozenset({"h1", "h2", "h3"})
BADGE_CLASSES: Final[frozenset[str]] = frozenset({"pill", "release-badge"})
FOOTER_SKIP_CLASSES: Final[frozenset[str]] = frozenset({"footer-cols", "footer-logo"})
GRID_HEADING_PARENTS: Final[frozenset[str]] = frozenset({"docs-map-col", "platform-tile"})
BUTTON_CLASSES: Final[frozenset[str]] = frozenset(
    {
        "hero-install-btn",
        "hero-requirements-btn",
        "hero-demo-link",
        "platform-install",
        "btn",
    }
)
README_TAIL_HEADINGS: Final[tuple[str, ...]] = (
    "Build from source",
    "License",
    "Contributing and security",
)

# Law 10.15: short allowlist naming what GitHub Markdown cannot carry directly.
ALLOWLIST: Final[dict[str, str]] = {
    "top": "sticky site navigation bar, dropdown menus, language switcher and theme toggle",
    "hero-demo": "interactive workspace demo player; linked from the hero Live demo button",
    "hero-badges": "README uses its own release, licence and platform badges",
    "readme-install": "README gives both one-line installers above the shared fit check",
    "demo-window": "interactive live-window widgets inside features and surfaces",
    "picker-controls": "interactive copy buttons, terminal tab bar and section radio pickers",
    "grid-tables": "docs-map, platform-tile and company-tier grids render as Markdown tables",
    "companies-offer": "the companies band opens on an offer sentence; README heads plan rows by the band label",
    "footer-nav": "site footer navigation columns and cookie-settings toggle",
    "readme-tail": "repository Build from source, License and Contributing sections after footer",
}

NUMBER_TOKEN: Final[re.Pattern[str]] = re.compile(r"\$?\d+(?:\.\d+)?(?:[Kk]\b|\+)?")
HTML_COMMENT: Final[re.Pattern[str]] = re.compile(r"<!--.*?-->", re.DOTALL)
README_INSTALL: Final[re.Pattern[str]] = re.compile(
    r"^<!-- readme-install:begin -->\n## Install\n(?:(?!^## ).)*?^<!-- readme-install:end -->\n",
    re.MULTILINE | re.DOTALL,
)
README_BADGES: Final[frozenset[str]] = frozenset(
    {"badge-release.svg", "badge-licence.svg", "badge-platforms.svg"}
)
MD_HEADING: Final[re.Pattern[str]] = re.compile(r"^(#{1,3})\s+(.+?)\s*$")
MD_TABLE_SEP: Final[re.Pattern[str]] = re.compile(r"^\|[\s:-]+(?:\|[\s:-]+)*\|\s*$")
SUMMARY_BLOCK: Final[re.Pattern[str]] = re.compile(
    r"<summary>(.*?)</summary>", re.IGNORECASE | re.DOTALL
)
BUTTON_TOKEN: Final[re.Pattern[str]] = re.compile(
    r"<a\s+([^>]+)>\s*<img\s+([^>]+)>\s*</a>"
    r"|\[!\[([^\]]*)\]\((images/readme/[^)]+)\)\]\(([^)]+)\)",
    re.IGNORECASE | re.DOTALL,
)
ATTR_PAIR: Final[re.Pattern[str]] = re.compile(r'([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*=\s*"([^"]*)"')
SVG_TEXT: Final[re.Pattern[str]] = re.compile(r"<text[^>]*>(.*?)</text>", re.IGNORECASE | re.DOTALL)
LINKED_MD_IMAGE: Final[re.Pattern[str]] = re.compile(r"\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)")
PLAIN_MD_IMAGE: Final[re.Pattern[str]] = re.compile(r"!\[[^\]]*\]\([^)]*\)")
MD_LINK: Final[re.Pattern[str]] = re.compile(r"\[([^\]]+)\]\([^)]*\)")
HTML_TAG: Final[re.Pattern[str]] = re.compile(r"<[^>]+>")


@dataclass
class SectionData:
    """Extracted headings, commands, numbers and button targets of one front-page section."""

    section_id: str
    headings: list[tuple[int, str]] = field(default_factory=list)
    grid_columns: list[str] = field(default_factory=list)
    row_headings: list[str] = field(default_factory=list)
    # Every ``<th>`` of the section's tables: the header row, then each row's first cell.
    table_headings: list[str] = field(default_factory=list)
    # The text of each command block: a ``<pre>`` on the front page, a fenced block in README.
    commands: list[str] = field(default_factory=list)
    # The commands the front page's terminal panels hold in ``<code>``, one per panel.
    terminal_commands: list[str] = field(default_factory=list)
    faq_questions: list[str] = field(default_factory=list)
    numbers: list[str] = field(default_factory=list)
    buttons: list[tuple[str, str]] = field(default_factory=list)
    # The front-page section holds an allowlisted demo window; a README section never does.
    has_demo: bool = False


@dataclass
class _Frame:
    """One open HTML element on the front-page parser stack."""

    tag: str
    elem_id: str
    classes: frozenset[str]
    skipped: bool
    is_demo: bool
    is_live_note: bool
    closes_section: bool


def normalize_space(text: str) -> str:
    """Collapse runs of whitespace (including non-breaking spaces) to single ASCII spaces."""
    return " ".join(text.replace("\xa0", " ").split())


def extract_numbers(text: str) -> list[str]:
    """Return all numeric tokens in ``text`` in reading order."""
    return NUMBER_TOKEN.findall(text)


def _command_text(lines: list[str]) -> str:
    """Return the text of one command block, one line per command and without blank lines."""
    kept = [normalize_space(line) for line in lines]
    return "\n".join(line for line in kept if line)


def resolve_href(href: str, site_url: str = SITE_URL) -> str:
    """Normalize a front-page or README button target to a canonical URL."""
    base = site_url.rstrip("/")
    clean = html.unescape(href.strip())
    if clean.startswith("/"):
        return f"{base}{clean}"
    if clean.startswith("#"):
        return f"{base}/{clean}"
    return clean


def _is_skipped_element(
    tag: str,
    elem_id: str,
    classes: frozenset[str],
    in_footer: bool,
) -> bool:
    """Return whether an HTML element is omitted by ``ALLOWLIST``."""
    if tag in IGNORED_TAGS:
        return True
    if (tag == "header" and elem_id == "top") or (tag == "section" and elem_id == "hero-demo"):
        return True
    if classes & BADGE_CLASSES:
        return True
    if tag == "fieldset" or elem_id == "compare-help" or "terminal-tabs" in classes:
        return True
    if tag == "button" and "copy" in classes:
        return True
    return in_footer and bool(classes & FOOTER_SKIP_CLASSES)


class _FrontPageParser(HTMLParser):
    """Extract ordered ``SectionData`` records from the built English front page."""

    def __init__(self, site_url: str = SITE_URL) -> None:
        super().__init__(convert_charrefs=True)
        self.site_url = site_url
        self.sections: list[SectionData] = []
        self._stack: list[_Frame] = []
        self._skip_depth = 0
        self._demo_depth = 0
        self._live_note_depth = 0
        self._current: SectionData | None = None
        self._text_parts: list[str] = []
        self._heading_level: int | None = None
        self._heading_in_grid = False
        self._heading_parts: list[str] = []
        self._summary_parts: list[str] | None = None
        self._button_href: str | None = None
        self._button_parts: list[str] = []
        self._th_parts: list[str] | None = None
        self._pre_parts: list[str] | None = None
        self._terminal_parts: list[str] | None = None

    def _is_active(self) -> bool:
        return self._skip_depth == 0 and (self._demo_depth == 0 or self._live_note_depth > 0)

    def _has_ancestor_class(self, targets: frozenset[str]) -> bool:
        return any(bool(frame.classes & targets) for frame in self._stack)

    def _in_footer(self) -> bool:
        return self._current is not None and self._current.section_id == "footer"

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = {key: (val or "") for key, val in attrs}
        elem_id = attr_map.get("id", "")
        classes = frozenset(attr_map.get("class", "").split())
        if self._current is not None:
            self._text_parts.append(" ")
            if self._th_parts is not None:
                # A child element of a table heading, such as <br> or <span>, reads as a space.
                self._th_parts.append(" ")
        if tag in VOID_TAGS:
            return
        skipped = _is_skipped_element(tag, elem_id, classes, self._in_footer())
        is_demo = "demo-window" in classes
        is_live_note = "live-note" in classes
        opens_section = (
            self._skip_depth == 0
            and not skipped
            and ((tag == "section" and bool(elem_id)) or (tag == "footer" and elem_id == "footer"))
        )
        if skipped:
            self._skip_depth += 1
        if is_demo:
            self._demo_depth += 1
            if self._current is not None:
                self._current.has_demo = True
        if is_live_note:
            self._live_note_depth += 1
        if opens_section:
            self._current = SectionData(section_id=elem_id)
            self._text_parts = []
        self._stack.append(
            _Frame(tag, elem_id, classes, skipped, is_demo, is_live_note, opens_section)
        )
        if self._current is not None and self._is_active():
            self._start_active_capture(tag, classes, attr_map)

    def _start_active_capture(
        self,
        tag: str,
        classes: frozenset[str],
        attr_map: dict[str, str],
    ) -> None:
        if tag in HEADING_TAGS:
            self._heading_level = int(tag[1])
            self._heading_in_grid = tag == "h3" and self._has_ancestor_class(GRID_HEADING_PARENTS)
            self._heading_parts = []
        elif tag == "summary" and self._has_ancestor_class(frozenset({"faq-item"})):
            self._summary_parts = []
        elif tag == "a" and (classes & BUTTON_CLASSES):
            self._button_href = resolve_href(attr_map.get("href", ""), self.site_url)
            self._button_parts = []
        elif tag == "th":
            self._th_parts = []
        elif tag == "pre":
            self._pre_parts = []
        elif tag == CODE_TAG and self._has_ancestor_class(frozenset({"terminal-panel"})):
            self._terminal_parts = []

    def handle_data(self, data: str) -> None:
        if self._current is None or not self._is_active():
            return
        self._text_parts.append(data)
        if self._heading_level is not None:
            self._heading_parts.append(data)
        if self._summary_parts is not None:
            self._summary_parts.append(data)
        if self._button_href is not None:
            self._button_parts.append(data)
        if self._th_parts is not None:
            self._th_parts.append(data)
        if self._pre_parts is not None:
            self._pre_parts.append(data)
        if self._terminal_parts is not None:
            self._terminal_parts.append(data)

    def handle_endtag(self, tag: str) -> None:
        if self._current is not None:
            self._text_parts.append(" ")
            if self._is_active():
                self._finish_active_capture(tag)
        if not self._stack:
            return
        idx = len(self._stack) - 1
        while idx >= 0 and self._stack[idx].tag != tag:
            idx -= 1
        if idx < 0:
            return
        while len(self._stack) > idx:
            frame = self._stack.pop()
            if frame.skipped:
                self._skip_depth -= 1
            if frame.is_demo:
                self._demo_depth -= 1
            if frame.is_live_note:
                self._live_note_depth -= 1
            if frame.closes_section and self._current is not None:
                self._current.numbers = extract_numbers(" ".join(self._text_parts))
                self.sections.append(self._current)
                self._current = None
                self._text_parts = []

    def _finish_active_capture(self, tag: str) -> None:
        assert self._current is not None
        if tag in HEADING_TAGS and self._heading_level == int(tag[1]):
            text = normalize_space("".join(self._heading_parts))
            if self._heading_in_grid:
                self._current.grid_columns.append(text)
            else:
                self._current.headings.append((self._heading_level, text))
            self._heading_level = None
        elif tag == "summary" and self._summary_parts is not None:
            self._current.faq_questions.append(normalize_space("".join(self._summary_parts)))
            self._summary_parts = None
        elif tag == "a" and self._button_href is not None:
            self._current.buttons.append(
                (normalize_space("".join(self._button_parts)), self._button_href)
            )
            self._button_href = None
        elif tag == "th" and self._th_parts is not None:
            self._current.table_headings.append(normalize_space("".join(self._th_parts)))
            self._th_parts = None
        elif tag == "pre" and self._pre_parts is not None:
            self._current.commands.append(_command_text("".join(self._pre_parts).split("\n")))
            self._pre_parts = None
        elif tag == CODE_TAG and self._terminal_parts is not None:
            self._current.terminal_commands.append(normalize_space("".join(self._terminal_parts)))
            self._terminal_parts = None


def parse_front_page(front_html: str, site_url: str = SITE_URL) -> list[SectionData]:
    """Parse the built English front page into ordered ``SectionData`` records.

    Args:
        front_html: Full HTML of the built English front page.
        site_url: Base URL used to resolve root-relative button targets.

    Returns:
        Ordered list of ``SectionData`` for every non-allowlisted section.
    """
    parser = _FrontPageParser(site_url=site_url)
    parser.feed(front_html)
    parser.close()
    return parser.sections


def _clean_inline_markdown(text: str) -> str:
    """Strip inline Markdown emphasis, links and HTML tags from a single heading or cell."""
    without_links = MD_LINK.sub(r"\1", text)
    without_tags = HTML_TAG.sub(" ", without_links)
    unescaped = html.unescape(without_tags)
    return unescaped.replace("**", "").replace("__", "").replace("`", "")


def _visible_markdown_line(line: str, in_fence: bool) -> str:
    """Convert one Markdown line into visible prose/code text for number extraction."""
    if in_fence:
        return line
    if MD_TABLE_SEP.match(line):
        return " "
    heading_match = MD_HEADING.match(line)
    working = heading_match.group(H2_LEVEL) if heading_match else line
    working = LINKED_MD_IMAGE.sub(" ", working)
    working = PLAIN_MD_IMAGE.sub(" ", working)
    working = MD_LINK.sub(r"\1", working)
    working = HTML_TAG.sub(" ", working)
    working = html.unescape(working)
    return working.replace("**", "").replace("__", "").replace("`", "")


def _extract_readme_buttons(
    block_text: str,
    section_id: str,
    site_url: str,
    repo_root: Path | None,
    svg_problems: list[str],
) -> list[tuple[str, str]]:
    """Extract ``(label, resolved_url)`` button pairs from a README section block."""
    buttons: list[tuple[str, str]] = []
    for match in BUTTON_TOKEN.finditer(block_text):
        if match.group(1) is not None:
            a_attrs = dict(ATTR_PAIR.findall(match.group(1)))
            img_attrs = dict(ATTR_PAIR.findall(match.group(H2_LEVEL)))
            src = img_attrs.get("src", "")
            if not src.startswith("images/readme/"):
                continue
            label = normalize_space(html.unescape(img_attrs.get("alt", "")))
            target = resolve_href(a_attrs.get("href", ""), site_url)
        else:
            label = normalize_space(html.unescape(match.group(3) or ""))
            src = match.group(4) or ""
            target = resolve_href(match.group(5) or "", site_url)
        if section_id == "hero" and src.removeprefix("images/readme/") in README_BADGES:
            continue
        buttons.append((label, target))
        _verify_button_svg(repo_root, section_id, src, label, svg_problems)
    return buttons


def _verify_button_svg(
    repo_root: Path | None,
    section_id: str,
    src: str,
    label: str,
    svg_problems: list[str],
) -> None:
    """Verify that a linked README button SVG exists and renders the same text as its alt."""
    if repo_root is None:
        return
    svg_path = repo_root / src
    if not svg_path.is_file():
        svg_problems.append(f"{section_id}: missing button SVG {src}")
        return
    svg_content = svg_path.read_text(encoding="utf-8")
    text_match = SVG_TEXT.search(svg_content)
    svg_label = normalize_space(html.unescape(text_match.group(1))) if text_match else ""
    if svg_label != label:
        svg_problems.append(
            f"{section_id}: button SVG {src} text {svg_label!r} does not match alt {label!r}"
        )


def _first_column(rows: list[str]) -> list[str]:
    """Return the first cell of each table row in ``rows``, up to the first other line."""
    cells: list[str] = []
    for row in rows:
        if not row.lstrip().startswith("|"):
            break
        cells.append(normalize_space(_clean_inline_markdown(row.strip().strip("|").split("|")[0])))
    return cells


def _add_table(section: SectionData, header_line: str, body_lines: list[str]) -> None:
    """Record one README table of ``section``: its header row, then each row's first cell.

    The first table of a section also names the grid columns and the row headings that
    ``_compare_section`` matches against a front-page grid.
    """
    cells = [
        normalize_space(_clean_inline_markdown(cell))
        for cell in header_line.strip().strip("|").split("|")
    ]
    if not any(cells):
        return
    row_headings = _first_column(body_lines)
    if not section.grid_columns:
        section.grid_columns = cells
        section.row_headings = row_headings
    section.table_headings.extend(cells)
    section.table_headings.extend(row_headings)


def _build_readme_section(
    section_id: str,
    lines: list[str],
    site_url: str,
    repo_root: Path | None,
    svg_problems: list[str],
) -> SectionData:
    """Parse one segmented README section into ``SectionData``."""
    section = SectionData(section_id=section_id)
    visible_parts: list[str] = []
    in_fence = False
    fenced_lines: list[str] = []
    for idx, line in enumerate(lines):
        if line.lstrip().startswith("```"):
            if in_fence:
                section.commands.append(_command_text(fenced_lines))
            in_fence = not in_fence
            fenced_lines = []
            continue
        if in_fence:
            fenced_lines.append(line)
        if not in_fence:
            heading_match = MD_HEADING.match(line)
            if heading_match:
                hashes, raw_title = heading_match.groups()
                section.headings.append(
                    (len(hashes), normalize_space(_clean_inline_markdown(raw_title)))
                )
            elif (
                line.lstrip().startswith("|")
                and idx + 1 < len(lines)
                and MD_TABLE_SEP.match(lines[idx + 1])
            ):
                _add_table(section, line, lines[idx + 2 :])
        visible_parts.append(_visible_markdown_line(line, in_fence))
    if in_fence:
        section.commands.append(_command_text(fenced_lines))

    block_text = "\n".join(lines)
    for raw_summary in SUMMARY_BLOCK.findall(block_text):
        cleaned = normalize_space(html.unescape(HTML_TAG.sub(" ", raw_summary)))
        section.faq_questions.append(cleaned)
    section.buttons = _extract_readme_buttons(
        block_text, section_id, site_url, repo_root, svg_problems
    )
    section.numbers = extract_numbers(" ".join(visible_parts))
    return section


def _split_preamble(preamble_lines: list[str]) -> list[tuple[str, list[str]]]:
    """Split pre-``##`` README lines into ``hero``, ``hero-machines`` and ``fit`` blocks."""
    start = 0
    for idx, line in enumerate(preamble_lines):
        if line.strip() == '<div align="center">':
            start = idx
            break
    buckets: dict[str, list[str]] = {}
    order: list[str] = []
    after_center = False
    for line in preamble_lines[start:]:
        stripped = line.strip()
        if stripped == "</div>":
            after_center = True
            continue
        if not stripped:
            continue
        if "images/readme/plate-" in stripped:
            kind = "hero-machines"
        elif after_center:
            kind = "fit"
        elif stripped.startswith("**Documentation:**") and "hero-machines" in buckets:
            continue
        else:
            kind = "hero"
        if kind not in buckets:
            buckets[kind] = []
            order.append(kind)
        buckets[kind].append(line)
    return [(kind, buckets[kind]) for kind in order]


def _segment_readme(readme_text: str) -> tuple[list[tuple[str, str, list[str]]], list[str]]:
    """Split ``README.md`` into ``(kind, title, lines)`` blocks and trailing tail headings."""
    cleaned = HTML_COMMENT.sub("", README_INSTALL.sub("", readme_text, count=1))
    preamble: list[str] = []
    raw_blocks: list[tuple[str, str, list[str]]] = []
    current_kind = ""
    current_title = ""
    current_lines: list[str] = []
    in_fence = False

    for line in cleaned.splitlines():
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
        if not in_fence:
            heading = MD_HEADING.match(line)
            if heading and len(heading.group(1)) == H2_LEVEL:
                if current_kind:
                    raw_blocks.append((current_kind, current_title, current_lines))
                current_kind = "h2"
                current_title = normalize_space(_clean_inline_markdown(heading.group(H2_LEVEL)))
                current_lines = [line]
                continue
            if (
                current_kind == "h2"
                and current_title not in README_TAIL_HEADINGS
                and line.strip() == "---"
            ):
                raw_blocks.append((current_kind, current_title, current_lines))
                current_kind = "footer"
                current_title = ""
                current_lines = []
                continue
        if current_kind:
            current_lines.append(line)
        else:
            preamble.append(line)

    if current_kind:
        raw_blocks.append((current_kind, current_title, current_lines))

    tail_headings: list[str] = []
    while raw_blocks and raw_blocks[-1][0] == "h2" and raw_blocks[-1][1] in README_TAIL_HEADINGS:
        _, title, _ = raw_blocks.pop()
        tail_headings.append(title)
    tail_headings.reverse()

    blocks = [(kind, "", lines) for kind, lines in _split_preamble(preamble)]
    blocks.extend(raw_blocks)
    return blocks, tail_headings


def _check_tail_headings(tail_headings: list[str]) -> list[str]:
    """Verify that trailing repository sections follow ``README_TAIL_HEADINGS`` in order."""
    allowed_order = [name for name in README_TAIL_HEADINGS if name in tail_headings]
    if tail_headings != allowed_order or len(tail_headings) != len(set(tail_headings)):
        return [
            f"readme-tail: trailing sections {tail_headings} must follow {list(README_TAIL_HEADINGS)}"
        ]
    return []


def _assign_readme_sections(
    raw_blocks: list[tuple[str, str, list[str]]],
    front_sections: list[SectionData],
    site_url: str,
    repo_root: Path | None,
    svg_problems: list[str],
) -> list[SectionData]:
    """Map segmented README blocks to ``SectionData`` records for comparison."""
    h2_to_id = {
        sec.headings[0][1]: sec.section_id
        for sec in front_sections
        if sec.headings and sec.headings[0][0] == H2_LEVEL
    }
    used_ids: set[str] = set()
    provisional: list[tuple[str, list[str]]] = []
    for kind, title, lines in raw_blocks:
        if kind != "h2":
            section_id = kind
        elif title in h2_to_id and h2_to_id[title] not in used_ids:
            section_id = h2_to_id[title]
        else:
            section_id = f"unknown:{title}"
        if not section_id.startswith("unknown:"):
            used_ids.add(section_id)
        provisional.append((section_id, lines))

    if len(provisional) == len(front_sections):
        repaired: list[tuple[str, list[str]]] = []
        for idx, (sec_id, lines) in enumerate(provisional):
            front_id = front_sections[idx].section_id
            if sec_id.startswith("unknown:") and front_id not in used_ids:
                repaired.append((front_id, lines))
                used_ids.add(front_id)
            else:
                repaired.append((sec_id, lines))
        provisional = repaired

    return [
        _build_readme_section(sec_id, lines, site_url, repo_root, svg_problems)
        for sec_id, lines in provisional
    ]


def _compares_commands(front: SectionData) -> bool:
    """Return whether a section's code blocks must be the front page's command blocks.

    Markdown cannot carry an allowlisted demo window (``ALLOWLIST["demo-window"]``) and
    stands in for it with a code block, so a section whose front page holds demo windows
    and no command block keeps code blocks of its own. Wherever the front page shows a
    command block, the README shows the same ones.
    """
    return bool(front.commands) or not front.has_demo


def _command_lines(blocks: list[str]) -> list[str]:
    """Return every line of ``blocks`` that is a command, not a shell comment."""
    return [line for block in blocks for line in block.split("\n") if not line.startswith("#")]


def _compare_commands(front: SectionData, readme: SectionData) -> list[str]:
    """Compare the command blocks and terminal panels of one paired section."""
    front_commands, readme_commands = front.commands, readme.commands
    # The panels' section is compared by name too: a page that lost every command must not pass.
    if front.section_id == TERMINAL_SECTION or front.terminal_commands:
        # README shows the panels as one block, each command under a comment saying what it does.
        front_commands = _command_lines(front.commands) + front.terminal_commands
        readme_commands = _command_lines(readme.commands)
    elif not _compares_commands(front):
        return []
    if readme_commands == front_commands:
        return []
    return [
        f"{front.section_id}: commands differ: front page has {front_commands}, "
        f"README has {readme_commands}"
    ]


def _compare_section(front: SectionData, readme: SectionData) -> list[str]:
    """Compare one paired front-page and README section: headings, commands, numbers, buttons."""
    sid = front.section_id
    problems: list[str] = []
    # A grid of titled cards, such as the company tiers, is a table with the titles in its first column.
    as_rows = readme.headings + [(3, name) for name in readme.row_headings]
    offer = sid == "companies" and readme.row_headings and front.headings[:1] != readme.headings[:1]
    if offer:
        # Every plan and every number of the band is still in README, which may say more.
        plans = [name for level, name in front.headings if level > H2_LEVEL]
        if plans != readme.row_headings:
            problems.append(
                f"{sid}: headings differ: front page has plans {plans}, README has {readme.row_headings}"
            )
        missing = sorted(set(front.numbers) - set(readme.numbers))
        if missing:
            problems.append(f"{sid}: numbers differ: README lacks {missing}")
    elif front.headings not in (readme.headings, as_rows):
        problems.append(
            f"{sid}: headings differ: front page has {front.headings}, README has {readme.headings}"
        )
    if front.grid_columns and readme.grid_columns != front.grid_columns:
        problems.append(
            f"{sid}: column headings differ: front page has {front.grid_columns}, "
            f"README has {readme.grid_columns}"
        )
    # The README renders a front-page table as a Markdown table whatever the page calls it, so
    # only a page that has ``<th>`` cells asks the README for the same headings.
    if front.table_headings and readme.table_headings != front.table_headings:
        problems.append(
            f"{sid}: table headings differ: front page has {front.table_headings}, "
            f"README has {readme.table_headings}"
        )
    problems.extend(_compare_commands(front, readme))
    if front.faq_questions and readme.faq_questions != front.faq_questions:
        problems.append(
            f"{sid}: FAQ headings differ: front page has {front.faq_questions}, "
            f"README has {readme.faq_questions}"
        )
    if not offer and readme.numbers != front.numbers:
        problems.append(
            f"{sid}: numbers differ: front page has {front.numbers}, README has {readme.numbers}"
        )
    if readme.buttons != front.buttons:
        problems.append(
            f"{sid}: button targets differ: front page has {front.buttons}, "
            f"README has {readme.buttons}"
        )
    return problems


def check(
    readme_text: str,
    front_html: str,
    site_url: str = SITE_URL,
    repo_root: Path | None = None,
) -> list[str]:
    """Compare ``readme_text`` against ``front_html`` and return one string per mismatch.

    Args:
        readme_text: Contents of ``README.md``.
        front_html: Rendered HTML of the English front page.
        site_url: Canonical base URL of the product site.
        repo_root: Optional checkout root used to verify linked ``images/readme/*.svg`` files.

    Returns:
        Empty list when ``README.md`` matches the built English front page; otherwise
        one descriptive problem line per mismatch.
    """
    front_sections = parse_front_page(front_html, site_url=site_url)
    if not front_sections:
        return ["front-page: built English front page contains no sections"]

    raw_blocks, tail_headings = _segment_readme(readme_text)
    svg_problems: list[str] = []
    readme_sections = _assign_readme_sections(
        raw_blocks, front_sections, site_url, repo_root, svg_problems
    )

    problems = _check_tail_headings(tail_headings)
    front_ids = [sec.section_id for sec in front_sections]
    readme_ids = [sec.section_id for sec in readme_sections]
    if readme_ids != front_ids:
        problems.append(
            f"section order differs: front page has {front_ids}, README has {readme_ids}"
        )

    readme_by_id = {
        sec.section_id: sec for sec in readme_sections if not sec.section_id.startswith("unknown:")
    }
    for front_sec in front_sections:
        readme_sec = readme_by_id.get(front_sec.section_id)
        if readme_sec is not None:
            problems.extend(_compare_section(front_sec, readme_sec))
    problems.extend(svg_problems)
    return problems


def _load_website_builder(repo_root: Path) -> ModuleType:
    """Load ``website/src/website_builder.py`` from ``repo_root``."""
    builder_path = repo_root / "website" / "src" / "website_builder.py"
    spec = importlib.util.spec_from_file_location("website_builder", builder_path)
    if spec is None or spec.loader is None:
        msg = f"cannot load website builder from {builder_path}"
        raise RuntimeError(msg)
    module = importlib.util.module_from_spec(spec)
    sys.modules["website_builder"] = module
    spec.loader.exec_module(module)
    return module


def render_english_front_page(repo_root: Path) -> tuple[str, str]:
    """Render the built English front page from ``repo_root`` and return ``(html, site_url)``."""
    module = _load_website_builder(repo_root)
    builder = module.WebsiteBuilder
    languages = builder.languages()
    english = next(lang for lang in languages if lang["code"] == "en")
    rendered = builder.front_links(builder.render_next(english, languages))
    return rendered, str(module.SITE_URL)


def check_repo(repo_root: Path) -> list[str]:
    """Check ``repo_root / 'README.md'`` against the built English front page of ``repo_root``."""
    readme_path = repo_root / "README.md"
    if not readme_path.is_file():
        return [f"README.md is missing at {readme_path}"]
    builder_path = repo_root / "website" / "src" / "website_builder.py"
    if not builder_path.is_file():
        return [f"website_builder.py is missing at {builder_path}"]
    front_html, site_url = render_english_front_page(repo_root)
    readme_text = readme_path.read_text(encoding="utf-8")
    return check(readme_text, front_html, site_url=site_url, repo_root=repo_root)


def main(argv: list[str] | None = None) -> int:
    """CLI entry point: check ``README.md`` against the built English front page."""
    args = sys.argv[1:] if argv is None else argv
    if len(args) > 1:
        sys.stderr.write("usage: site_readme_check.py [REPO_ROOT]\n")
        return 2
    repo_root = Path(args[0]).resolve() if args else Path(__file__).resolve().parents[2]
    problems = check_repo(repo_root)
    for line in problems:
        sys.stdout.write(f"{line}\n")
    if problems:
        sys.stdout.write(f"{len(problems)} problems\n")
        return 1
    sys.stdout.write("README.md matches the built English front page\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
