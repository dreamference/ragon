"""Passages of the public site and docs, and the search over them (docs/dev/site-assistant.md)."""

from __future__ import annotations

import html
import importlib.util
import math
import re
import sys
import textwrap
import unicodedata
from collections import Counter
from dataclasses import dataclass, field, replace
from html.parser import HTMLParser
from pathlib import Path
from typing import Any, Final

import figures

# What the published site leaves out (mkdocs.yml exclude_docs), the release notes, whose old facts would be
# answered as current ones, and the two pages that open with the site's slogans.
EXCLUDED: Final[tuple[str, ...]] = (
    "dev",
    "overrides",
    "releases",
    "index.md",
    "local-coding-agent.md",
)
# A section up to this length is one passage; a longer one also gives each table row on its own.
SECTION_CHARS: Final[int] = 1500
# Up to this length a section is offered whole; above it, it is cut between paragraphs.
WHOLE_CHARS: Final[int] = 3000
WORD: Final[re.Pattern[str]] = re.compile(r"[a-z0-9]+")
HEADING: Final[re.Pattern[str]] = re.compile(r"^(#{1,4})\s+(.*)$")
FENCED: Final[re.Pattern[str]] = re.compile(
    r"^([ \t]*```.*?^[ \t]*```)[ \t]*$", re.DOTALL | re.MULTILINE
)
ITEM: Final[re.Pattern[str]] = re.compile(r"\s*(?:[-*]|\d+\.) ")
# What hangs under the paragraph before it: a list, or anything indented.
HANGING: Final[re.Pattern[str]] = re.compile(r"\s|(?:[-*]|\d+\.) ")
CELL: Final[re.Pattern[str]] = re.compile(r"(?<!\\)\|")
# Only real tags: a placeholder such as ``<version>`` in a command is part of the text.
MARKUP: Final[re.Pattern[str]] = re.compile(
    r"</?(?:a|p|br|div|span|img|code|pre|b|i|em|strong|table|thead|tbody|tr|td|th|ul|ol|li|"
    r"details|summary|kbd|sub|sup|figure|video|source|picture|bdi|h[1-6])\b[^>]*>|"
    r"\{[^}\n]*\}|!\[[^\]]*\]\([^)]*\)|\*\*|^[ \t]*(?:!!!|\?\?\?\+?) *\w*",
    re.MULTILINE,
)
LINK: Final[re.Pattern[str]] = re.compile(
    r"(?<!!)\[((?:`[^`]*`|[^\[\]`])+)\]\([^)\s]*(?: \"[^\"]*\")?\)"
)
EMPHASIS: Final[re.Pattern[str]] = re.compile(r"(?<![\w*`/])\*([^*\s`][^*\n`]*)\*(?![\w*`])")
CODE: Final[re.Pattern[str]] = re.compile(r"(`+)((?:(?!\n\s*\n).)+?)\1", re.DOTALL)
# A place the website builder fills; text with one left in is not what the site says.
UNFILLED: Final[re.Pattern[str]] = re.compile(r"\[\[[A-Za-z_][\w:.-]*\]\]|(?<!\$)\{\{[^}\n]*\}\}")
# The site's pages: the builder's own renderer, the path behind the language code, the page's name.
SITE_PAGES: Final[tuple[tuple[str, str, str], ...]] = (
    ("render_next", "", "Ragon"),
    ("render_companies", "companies/", "Ragon for companies"),
    ("render_privacy", "privacy/", "Privacy"),
)
# The front page's sections that state facts. The others are headlines ("By default, no telemetry leaves the machine"),
# comparisons and samples, which leave their exceptions out.
# The plans are taken from the companies page, which has them in full.
FRONT_SECTIONS: Final[frozenset[str]] = frozenset({"fit", "benchmarks", "platforms", "faq"})
# The companies page's opening (what is free, what is paid) and its plan cards are one passage.
PLANS: Final[str] = "plans"
PLAN_NAMES: Final[tuple[str, ...]] = ("community", "business", "enterprise")
# "Free" as said of a program, not of disk or memory.
FREE: Final[str] = (
    r"^free$|\bfree (?:and|of charge|to use|for|forever|software|plan|version|trial)\b|"
    r"\b(?:is|are|be|stays?|remains?|really|completely|always|for|a) free\b"
    r"(?! (?:at|when|waits?|chat|memory|disk|space)\b)"
)
# Passages that belong together: whatever speaks of the subject on the left is shown with the passage on the right (its
# address, and the parts its title and text must have), which has the other half or the conditions. The rule goes by
# the subject and not by the sentence, so it holds for a sentence that is written later.
BELONGS: Final[tuple[tuple[re.Pattern[str], str, tuple[str, ...]], ...]] = (
    (
        re.compile(
            rf"/#procurement\b|{FREE}|[$€£]\d|\b(?:gratis|pric(?:e[sd]?|ing)|paid|pay(?:s|ing|ments?)?|money|usd|"
            r"invoices?(?!\.)|euros?|dollars?|cents?|fees?|charge[sd]?|billed|billing|subscriptions?|electricity|"
            r"costs?(?! (?:of|context|results)\b))\b",
            re.IGNORECASE | re.MULTILINE,
        ),
        f"/en/companies/#{PLANS}",
        # What costs nothing, and the paid plans: with one half gone, the other would mislead.
        ("the software is free and open source", "\nBusiness\n", "\nEnterprise\n", " USD a month"),
    ),
    (
        re.compile(r"air.?gap", re.IGNORECASE),
        "/docs/reference/privacy/",
        (": Air-gapped sessions\n",),
    ),
    (
        re.compile(r"\b(?:32|36)[ -]?(?:gi?b|gigabytes?)\b", re.IGNORECASE),
        "/docs/get-started/system-requirements/",
        (": Memory tiers and 32 GiB refusal\n",),
    ),
    (
        re.compile(
            r"/enterprise-sign-in/|\b(?:openid|oidc|(?<!node )sso|saml|ldap|entra|okta|keycloak)\b",
            re.IGNORECASE,
        ),
        "/en/companies/#features",
        ("OpenID Connect provider",),
    ),
    (
        re.compile(
            r"\btelemetry\b|\b(?:processed|stored) there\b|"
            r"\b(?:stays?|kept|remains?) (?:on|in|inside|within) (?:your|the|this) (?:own )?"
            r"(?:hardware|machines?|computers?|network|house|building|company)\b|"
            r"\b(?:nothing|never|not|no (?:code|data|prompts?)|what data)\b[^.\n]{0,30}\b(?:leaves?|leaving) "
            r"(?:your|the|this) (?:own )?(?:hardware|machines?|computers?|network|house|building)\b",
            re.IGNORECASE,
        ),
        "/docs/reference/privacy/",
        (": What reaches the network, and when\n",),
    ),
    # No limit on the bill is not a promise that one machine serves everybody.
    (
        re.compile(
            r"\busers (?:are )?(?:not )?counted\b|\bunlimited (?:\w+ )?(?:users|people)\b|"
            r"\b(?:users|people)\b[^.\n]{0,40}\b(?:unlimited|without (?:a )?limit)\b|"
            r"\b(?:per|for each|for every)[ -](?:user|person)\b",
            re.IGNORECASE,
        ),
        "/en/companies/#sizing",
        (": Sizing\n",),
    ),
)
# What a title or a question may name: one kind of machine, one way in, one app. A passage whose title names one is
# true of that one only, so it is offered only when the question names it too. DGX Spark is not here: the pages
# take it as the usual node. A title that names three or more compares them. In a title, "windows" with a small letter
# are those on a screen.
SCOPES: Final[tuple[re.Pattern[str], ...]] = tuple(
    re.compile(rf"\b(?:{words})\b", re.IGNORECASE)
    for words in (
        r"macs?|macbooks?|imac|macos|apple|m[1-9]",
        r"(?-i:Windows|WINDOWS)|win ?1[01]|powershell",
        r"amd|ryzen|strix|radeon",
        r"away|travel\w*|abroad|on the road|remote(?:ly)?(?! editor)|far away|another site|"
        r"from (?:outside|anywhere|home|work|the office)|"
        r"outside (?:the|our|my) (?:office|house|building|network)|overlay|"
        r"netbird|relay|vpn",
        "vs ?code|editors?|ide|extension",
        "signal",
        "matrix",
        "telegram",
        "discord",
        "kakao(?:talk)?",
        "wechat",
        # The website itself, which is not the program.
        r"(?:this|your) (?:site|page|chat|panel|assistant)|(?:this |your )?(?:website|web site)|cookies?|"
        r"advertis\w*|opt(?:ing)?[ -]out|eu and uk visitors",
    )
)
# Other words by which a question means one of them, with a title that names it. They limit no passage.
MEANT: Final[tuple[tuple[re.Pattern[str], str], ...]] = tuple(
    (re.compile(rf"\b(?:{words})\b", re.IGNORECASE), name)
    for words, name in (
        (r"(?<!bare[ -])metal|neural engine|dmg|os x", "Mac"),
        (r"windows|wsl ?2?|smart app control", "Windows"),
        (r"tailscale|wireguard|off[ -]?site|out of (?:the|our|my) office", "Away"),
        # The panel's name; "ask Ragon to run the tests" is about the program.
        (r"ask ragon(?! to\b)", "This website"),
    )
)
# An option's example value is no statement on what is supported.
EXAMPLE: Final[re.Pattern[str]] = re.compile(r"^Option: .*\b(?:examples?:|e\.g\.)", re.MULTILINE)
# A note under a table that bears one of these marks belongs to the rows with the same mark; one that speaks of
# the rows as a whole keeps the table in one piece.
MARKS: Final[str] = "†‡§¹²³"
ALL_ROWS: Final[re.Pattern[str]] = re.compile(
    r"(?:Apart from|Besides|Beyond|Other than|Except for|In addition to) (?:these|those|this|that|them)\b|"
    r"(?:All|None|Any|Each|Both) of (?:these|those|them)\b|(?:These|Those|They)\b"
)
# Sentences of the pages that say more than is true, or are true of one feature and read as if of all of Ragon,
# with their tracker issues. A passage that holds one is left out. When a page is put right, a test fails until
# its line here is gone.
BLANKET: Final[dict[str, int]] = {
    "With /airgapped on, all of it is off": 3267,
    "/airgapped on turns all of it off": 3267,
}
MAIL_LINK: Final[str] = "companies-mail"
SKIPPED_TAGS: Final[frozenset[str]] = frozenset(
    {"header", "footer", "nav", "script", "style", "svg", "head", "button"}
)
# The documentation on prices, privacy (who gets in, and who no longer does) and hardware: with the site's pages it
# is offered for every question.
CORE_DOCS: Final[tuple[str, ...]] = (
    "reference/privacy.md",
    "get-started/system-requirements.md",
    "get-started/will-it-run.md",
    "community/faq.md",
    "nodes/accounts.md",
    "nodes/enterprise-sign-in.md",
)
STOP: Final[frozenset[str]] = frozenset(
    "a an and are as at be been but by can could did do does for from had has have how i if in into is it its "
    "me my of on or our so some than that the their them then there these they this those to us was we were "
    "what when where which who why will with would you your about tell please".split()
)


@dataclass(frozen=True)
class Passage:
    """One piece of a public page, word for word, with the pieces in other languages by language code."""

    title: str
    url: str
    text: str
    core: bool = False
    local: dict[str, Passage] = field(default_factory=dict, compare=False, repr=False)


@dataclass
class Section:
    """The text under one heading: its title, its address and its blocks; a table row is a block of its own."""

    title: str
    url: str
    blocks: list[str] = field(default_factory=list)
    rows: set[int] = field(default_factory=set)
    tops: set[int] = field(default_factory=set)
    cells: dict[int, list[str]] = field(default_factory=dict)

    def whole(self) -> str:
        """Return the section's text."""
        return "\n\n".join(self.blocks)

    def add_row(self, text: str, top: bool, cells: list[str] | None = None) -> None:
        """Add a table row; ``top`` is true for the first one of a table, ``cells`` are the lines of a page's cells."""
        self.rows.add(len(self.blocks))
        if cells is not None:
            self.cells[len(self.blocks)] = cells
        if top:
            self.tops.add(len(self.blocks))
        self.blocks.append(text)

    def lines(self) -> list[list[str]]:
        """Return the lines of the title and of each block: a row has one for each cell, paragraph and bar."""
        blocks = [self.cells.get(number, [block]) for number, block in enumerate(self.blocks)]
        return [[self.title], *blocks]

    def pieces(self) -> list[tuple[int, ...]]:
        """Return the passages to cut, each as the numbers of its blocks.

        A section is one passage as long as it is short, and also when anything stands under a table in it, so
        that no condition, exception or note is cut off. Else each table row is a passage too, with the paragraph
        before its table. Only a very long section is cut: between paragraphs, its rows with their notes.
        """
        every = tuple(range(len(self.blocks)))
        length = len(self.whole())
        if length <= SECTION_CHARS:
            return [every] if " " in self.whole() else []
        found: list[tuple[int, ...]] = []
        before: set[int] = set()
        noted = False
        for table in self.tables():
            intro = self.intro(table[0])
            before.update(intro)
            notes = self.notes(table[-1])
            noted = noted or bool(notes)
            if any(ALL_ROWS.match(self.blocks[note]) for note in notes[:1]):
                found.append((*intro, *table, notes[0]))
            else:
                found.extend((*intro, row, *self.noted(intro, row, notes)) for row in table)
        if length <= WHOLE_CHARS:
            return [every] if noted else [*found, every]
        group: tuple[int, ...] = ()
        for number in every:
            if number in self.rows or number in before:
                continue
            if group and sum(len(self.blocks[n]) for n in (*group, number)) > SECTION_CHARS:
                found.append(group)
                group = ()
            group = (*group, number)
        return [*found, group] if group else found

    def tables(self) -> list[list[int]]:
        """Return the rows of each table."""
        tables: list[list[int]] = []
        for row in sorted(self.rows):
            if tables and row not in self.tops and tables[-1][-1] == row - 1:
                tables[-1].append(row)
            else:
                tables.append([row])
        return tables

    def notes(self, last: int) -> list[int]:
        """Return the paragraphs under a table's last row, without the one that opens the next table."""
        top = min((top for top in self.tops if top > last), default=None)
        end = len(self.blocks) if top is None else top - len(self.intro(top))
        return list(range(last + 1, end))

    def intro(self, top: int) -> tuple[int, ...]:
        """Return the paragraph that opens a table, if any.

        A marked note under another table belongs to that one, unless it ends in a colon.
        """
        number = top - 1
        if number < 0 or number in self.rows:
            return ()
        said = self.blocks[number]
        note = said[0] in MARKS and not said.endswith(":") and min(self.rows) < number
        return () if note else (number,)

    def noted(self, intro: tuple[int, ...], row: int, notes: list[int]) -> tuple[int, ...]:
        """Return the notes that go with one row: its marks, and the paragraphs next to the table that fit."""
        marked = [n for n in notes if self.blocks[n][0] in MARKS]
        kept = [n for n in marked if self.blocks[n][0] in self.blocks[row]]
        length = sum(len(self.blocks[n]) for n in (*intro, row, *kept))
        for note in notes:
            if note in marked:
                continue
            length += len(self.blocks[note])
            if length > SECTION_CHARS or "\n" in self.blocks[note]:
                break
            kept.append(note)
        return tuple(sorted(kept))

    def passage(self, piece: tuple[int, ...]) -> Passage:
        """Return one passage of the section."""
        return Passage(self.title, self.url, "\n\n".join(self.blocks[number] for number in piece))

    def digits(self) -> list[int]:
        """Return the digits of the text, sorted: a translation states the same figures."""
        return sorted(unicodedata.digit(one) for one in self.whole() if one.isdigit())

    def agrees(
        self,
        style: figures.Style,
        other: Section,
        other_style: figures.Style,
        names: frozenset[str] = frozenset(),
    ) -> bool:
        """Return True when a translation states the same prices and figures in the same places, of the same products.

        Args:
            style: How this section's language, English, writes figures.
            other: The translated section, cut into the same blocks.
            other_style: How its language writes figures.
            names: The names of the products on the pages.
        """
        return (
            self.digits() == other.digits()
            and figures.agree(
                [self.title, *self.blocks], style, [other.title, *other.blocks], other_style
            )
            and all(
                figures.same_products(lines, style, theirs, other_style, names)
                for lines, theirs in zip(self.lines(), other.lines(), strict=True)
            )
        )


def site_builder(root: Path) -> Any:
    """Return the checkout's website builder module, loaded once per checkout."""
    path = (root / "website" / "src" / "website_builder.py").resolve()
    name = f"site_assistant_builder_{abs(hash(str(path)))}"
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(name, path)
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return sys.modules[name]


# Stands between the lines of a table's cell while a page is read; ``str.split`` takes it for a space.
LINE: Final[str] = "\x1f"


class PageReader(HTMLParser):
    """Cut a built page at its own headings; a table row names its columns."""

    def __init__(self, url: str, name: str) -> None:
        super().__init__()
        self.url, self.name = url, name
        self.anchor = ""
        self.sections: list[tuple[str, Section]] = [("", Section(name, url))]
        self._skipped: list[str] = []
        self._text: list[str] = []
        self._heading: str | None = None
        self._head: list[str] = []
        self._row: list[str] | None = None
        self._top = False

    def block(self, row: list[str] | None = None) -> None:
        """Close the running paragraph, heading text or table row, which comes with its cells as they were read."""
        said = re.sub(r" +([,.;:)])", r"\1", " ".join("".join(self._text).split()))
        self._text.clear()
        if said:
            section = self.sections[-1][1]
            if row is not None:
                lines = (" ".join(line.split()) for cell in row for line in cell.split(LINE))
                section.add_row(said, self._top, [line for line in lines if line])
                self._top = False
            else:
                section.blocks.append(said)

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        """Track skipped parts, sections, headings and table rows."""
        given = dict(attrs)
        marks = set((given.get("class") or "").split())
        if tag == "svg" and given.get("role") == "img":
            # A check mark is a picture; its label says what the cell says.
            self.handle_label(given.get("aria-label") or "")
        if self._skipped:
            if tag == self._skipped[-1]:
                self._skipped.append(tag)
        elif (tag in SKIPPED_TAGS and "section-intro" not in marks) or (
            tag == "a" and marks - {MAIL_LINK}
        ):
            # A link with a class is a button; a section's own header introduces its figures.
            self._skipped.append(tag)
        elif tag in ("section", "h1", "h2", "h3", "summary"):
            self.block()
            if tag in ("section", "h2") and given.get("id"):
                self.anchor = str(given["id"])
            if tag == "section":
                self._open("")
            else:
                self._heading = tag
        elif tag in ("table", "pre"):
            self.block()
            self._head = [] if tag == "table" else self._head
        elif tag == "tr":
            self._row = []
        elif tag in ("td", "th") and self._row is not None:
            self._row.append("")
        elif tag in ("p", "li", "div", "span", "br"):
            self._add(LINE if tag in ("p", "li", "div", "br") else " ")

    def handle_endtag(self, tag: str) -> None:
        """Close what ``handle_starttag`` opened."""
        if self._skipped:
            if tag == self._skipped[-1]:
                self._skipped.pop()
        elif self._heading == tag:
            self._heading = None
            title = " ".join("".join(self._text).split())
            self._text.clear()
            self._open(title)
        elif tag == "tr" and self._row is not None:
            row, self._row = self._row, None
            cells = [" ".join(cell.split()) for cell in row]
            if not self._head:
                self._head, self._top = cells, True
            elif len(cells) > 1:
                self._text.append(labelled(self._head, cells))
                self.block(row)
        elif tag in ("p", "li", "div", "pre") and self._row is None and self._heading is None:
            self.block()
        elif tag in ("p", "li", "div", "span"):
            self._add(LINE if tag in ("p", "li", "div", "br") else " ")

    def handle_data(self, data: str) -> None:
        """Keep the visible text."""
        if not self._skipped:
            self._add(data)

    def _open(self, title: str) -> None:
        """Start a section of the page."""
        url = f"{self.url}#{self.anchor}" if self.anchor else self.url
        name = f"{self.name}: {title}" if title else self.name
        self.sections.append((self.anchor, Section(name, url)))

    def handle_label(self, label: str) -> None:
        """Keep the label of a picture that stands in a table."""
        if self._row:
            self._row[-1] += f" {label} "

    def _add(self, data: str) -> None:
        if self._row is None:
            self._text.append(data)
        elif self._row:
            self._row[-1] += data


def joined(sections: list[Section], name: str, url: str) -> Section:
    """Return sections of a page as one; each keeps its heading as a line."""
    blocks: list[str] = []
    for section in sections:
        heading = section.title.removeprefix(name).removeprefix(": ")
        blocks.extend([heading, *section.blocks] if heading else section.blocks)
    return Section(name, url, blocks)


def scopes(question: str) -> set[int]:
    """Return which of the ``SCOPES`` a question names, by their names or by other words for them."""
    meant = [name for words, name in MEANT if words.search(question)]
    return named("\n".join([question, *meant]))


def named(text: str) -> set[int]:
    """Return which of the ``SCOPES`` a text names."""
    return {number for number, words in enumerate(SCOPES) if words.search(text)}


def scope(title: str) -> set[int]:
    """Return what a passage is limited to by its title; nothing for one that compares several."""
    limits = named(title)
    return limits if len(limits) < 3 else set()


def doc_url(relative: Path) -> str:
    """Return the published address of one documentation page."""
    stem = relative.with_suffix("")
    parts = stem.parts[:-1] if stem.name == "index" else stem.parts
    return "/docs/" + "".join(f"{part}/" for part in parts)


def shown(markdown: str) -> str:
    """Return Markdown as the page shows it: without markup, what stands in backticks untouched."""
    markdown = LINK.sub(r"\1", re.sub(r"<!--.*?-->", "", markdown, flags=re.DOTALL))
    markdown = EMPHASIS.sub(r"\1", markdown)
    said, end = "", 0
    for code in CODE.finditer(markdown):
        said += MARKUP.sub("", markdown[end : code.start()]) + code.group(2)
        end = code.end()
    return said + MARKUP.sub("", markdown[end:])


def labelled(names: list[str], row: list[str]) -> str:
    """Return a table row with each cell under its column's name."""
    if len(names) != len(row):
        return " ".join(row)
    return "; ".join(f"{name}: {cell}" if name else cell for name, cell in zip(names, row) if cell)


class SiteIndex:
    """BM25 over the public pages' passages; nothing outside ``docs/`` and the built pages."""

    def __init__(self, passages: list[Passage], belongs: bool = False) -> None:
        for passage in passages:
            for one in (passage, *passage.local.values()):
                if UNFILLED.search(f"{one.title} {one.text}"):
                    raise ValueError(f"unfilled place in the passage {one.title!r} ({one.url})")
        self.passages = passages
        self.belongs = [
            (subject, self.other_half(url, parts)) for subject, url, parts in BELONGS if belongs
        ]
        self._scopes = [scope(passage.title) for passage in passages]
        self.core = [passage for passage in passages if passage.core]
        self._terms = [Counter(self.words(f"{p.title} {p.title} {p.text}")) for p in passages]
        self._lengths = [sum(counts.values()) for counts in self._terms]
        self._average = (sum(self._lengths) / len(self._lengths)) if passages else 1.0
        self._frequency: Counter[str] = Counter()
        for counts in self._terms:
            self._frequency.update(counts.keys())

    def other_half(self, url: str, parts: tuple[str, ...]) -> Passage:
        """Return a passage of ``BELONGS``; without it, the service must not start."""
        for one in self.passages:
            if one.url == url and all(part in f"{one.title}\n{one.text}" for part in parts):
                return one
        needed = " and ".join(repr(part.strip(": \n")) for part in parts)
        raise ValueError(f"no passage with {needed} at {url}, which belongs to others")

    def together(self, passages: list[Passage]) -> list[Passage]:
        """Return the passages, and after them those without which they would mislead."""
        shown = list(passages)
        for one in shown:
            for subject, other in self.belongs:
                if other not in shown and subject.search(f"{one.url}\n{one.title}\n{one.text}"):
                    shown.append(other)
        return shown

    @staticmethod
    def words(text: str) -> list[str]:
        """Return the text's search words: lower case, without stop words and a plural ``s``."""
        return [
            word[:-1] if len(word) > 3 and word.endswith("s") else word
            for word in WORD.findall(text.lower())
            if word not in STOP
        ]

    @classmethod
    def from_repository(cls, root: Path) -> SiteIndex:
        """Build the index from a checkout's public docs and the pages as the site shows them.

        Args:
            root: The repository root.

        Returns:
            The index.
        """
        docs = root / "docs"
        passages = cls.site(root)
        for path in sorted(docs.rglob("*.md")):
            relative = path.relative_to(docs)
            # A link out of docs/ would put a file that is not public into the index.
            if relative.parts[0] in EXCLUDED or not path.resolve().is_relative_to(docs.resolve()):
                continue
            core = relative.as_posix() in CORE_DOCS
            for part in cls.split(path.read_text(encoding="utf-8"), doc_url(relative)):
                general = core and not scope(part.title)
                pieces = part.pieces()
                if any(
                    url == part.url and f": {part.title.partition(': ')[2]}\n" in keys
                    for _, url, keys in BELONGS
                ):
                    pieces = [tuple(range(len(part.blocks)))]
                passages.extend(replace(part.passage(piece), core=general) for piece in pieces)
        return cls(
            [
                one
                for one in passages
                if not any(said in one.text for said in BLANKET) and not EXAMPLE.search(one.text)
            ],
            belongs=True,
        )

    @classmethod
    def styles(cls, root: Path) -> dict[str, figures.Style]:
        """Return how each language of the site writes figures, from the builder and the plans' names."""
        module = site_builder(root)
        builder = module.WebsiteBuilder
        languages = builder.languages()

        def name(language: dict[str, Any], plan: str) -> str:
            said = builder.fill_page(f"{{{{companies.{plan}}}}}", language, languages, "/")
            return " ".join(html.unescape(said).split())

        return {
            language["code"]: figures.Style(
                language["code"],
                module.THOUSANDS_SEPARATORS.get(language["code"], figures.ENGLISH_MARK),
                tuple(name(language, plan) for plan in PLAN_NAMES),
            )
            for language in languages
        }

    @classmethod
    def site(cls, root: Path) -> list[Passage]:
        """Return the passages of the site's own pages, each with its text in the site's other languages.

        A page whose sections do not line up with the English page, and a section with another price for a plan
        or a period, or with other figures, is left out for that language: the visitor is shown the English text.
        """
        module = site_builder(root)
        builder = module.WebsiteBuilder
        languages = builder.languages()
        styles = cls.styles(root)
        # The panel's own privacy text is on the page only when the panel is, which is when this runs.
        note = (module.NEXT_SRC_DIR / "assist" / "privacy.html").read_text(encoding="utf-8")

        def read(language: dict[str, Any], render: str, path: str, name: str) -> list[Section]:
            code = language["code"]
            url = f"/{code}/{path}" if path or code != "en" else "/"
            page = getattr(builder, render)(language, languages)
            if render == "render_privacy" and not builder.assist_enabled():
                page += builder.fill_page(note, language, languages, url)
            reader = PageReader(url, name)
            reader.feed(page)
            reader.block()
            if render == "render_companies":
                parts = [one for anchor, one in reader.sections if anchor in ("", PLANS)]
                rest = [one for anchor, one in reader.sections if anchor not in ("", PLANS)]
                there = any(anchor == PLANS for anchor, _ in reader.sections)
                return [joined(parts, name, f"{url}#{PLANS}"), *rest] if there else rest
            return [
                section for anchor, section in reader.sections if path or anchor in FRONT_SECTIONS
            ]

        passages: list[Passage] = []
        pages: list[tuple[list[Section], dict[str, list[Section]]]] = []
        for render, path, name in SITE_PAGES:
            english = read(
                next(one for one in languages if one["code"] == "en"), render, path, name
            )
            others = {
                language["code"]: read(language, render, path, name)
                for language in languages
                if language["code"] != "en"
            }
            shape = [(len(section.blocks), section.rows) for section in english]
            others = {
                code: sections
                for code, sections in others.items()
                if [(len(section.blocks), section.rows) for section in sections] == shape
            }
            pages.append((english, others))
        names = figures.products(
            [
                (lines, [sections[number].lines()[place] for sections in others.values()])
                for english, others in pages
                for number, section in enumerate(english)
                for place, lines in enumerate(section.lines())
            ],
            styles["en"],
        )
        for english, others in pages:
            for number, section in enumerate(english):
                same = {
                    code: sections[number]
                    for code, sections in others.items()
                    if section.agrees(styles["en"], sections[number], styles[code], names)
                }
                for piece in section.pieces():
                    local = {code: other.passage(piece) for code, other in same.items()}
                    passages.append(
                        replace(section.passage(piece), core=not scope(section.title), local=local)
                    )
        footer = "".join(
            re.findall(
                r"<footer.*?</footer>", builder.render_next(languages[0], languages), re.DOTALL
            )
        )
        maker = [
            " ".join(html.unescape(line).split())
            for line in re.sub(r"<[^>]+>", "\n", footer).split("\n")
            if "Dreamference" in line
        ]
        if maker:
            text = "\n".join(dict.fromkeys(maker))
            passages.append(Passage("Ragon: who makes Ragon", "/", text, core=True))
        return passages

    @staticmethod
    def split(markdown: str, url: str) -> list[Section]:
        """Cut one page at its headings; a paragraph keeps the list or command that hangs under it."""
        sections = [Section(url, url)]
        page = ""
        names: list[str] = []
        joint, top = "", False

        def add(said: str, hangs: bool) -> None:
            section = sections[-1]
            if (
                not section.blocks
                or len(section.blocks) - 1 in section.rows
                or not (joint or hangs)
            ):
                section.blocks.append(said)
            else:
                section.blocks[-1] += ("\n" if hangs else joint) + said

        # Every second part is a fenced block, which stays as it is written.
        for number, part in enumerate(FENCED.split(markdown)):
            if number % 2:
                add(textwrap.dedent("\n".join(part.strip("\n").split("\n")[1:-1])), hangs=True)
                names, joint = [], "\n"
                continue
            for line in shown(part).splitlines():
                found = HEADING.match(line)
                if found:
                    heading = found.group(2).strip()
                    page = page or heading
                    title = heading if heading == page else f"{page}: {heading}"
                    sections.append(Section(title, url))
                    names, joint = [], ""
                elif line.lstrip().startswith("|"):
                    row = [
                        cell.strip().replace("\\|", "|") for cell in CELL.split(line.strip()[1:-1])
                    ]
                    if not names:
                        names, top = row, True
                    elif not all(set(cell) <= set("-: ") for cell in row):
                        sections[-1].add_row(labelled(names, row), top)
                        top = False
                elif line.strip():
                    add(
                        " ".join(line.split()),
                        hangs=bool(HANGING.match(line))
                        and not (joint == " " and line[0] == " " and not ITEM.match(line)),
                    )
                    names, joint = [], " "
                else:
                    names, joint = [], ""
        return [section for section in sections if section.blocks]

    def search(self, query: str, limit: int = 8, minimum: float = 1.5) -> list[Passage]:
        """Return the best passages for a query, or nothing when none is close enough.

        A passage limited to one machine, way in or app is left out unless the query names that.

        Args:
            query: The question or its English search words.
            limit: The most passages to return.
            minimum: The score the best passage needs; below it the question is not about the site.

        Returns:
            Passages, best first.
        """
        terms = set(self.words(query))
        asked = scopes(query)
        count = len(self.passages)
        scored: list[tuple[float, int]] = []
        for index, counts in enumerate(self._terms):
            if self._scopes[index] and not self._scopes[index] & asked:
                continue
            score = 0.0
            for term in terms:
                seen = counts.get(term, 0)
                if seen:
                    rarity = math.log(
                        1 + (count - self._frequency[term] + 0.5) / (self._frequency[term] + 0.5)
                    )
                    length = 0.25 + 0.75 * self._lengths[index] / self._average
                    score += rarity * seen * 2.2 / (seen + 1.2 * length)
            if score:
                # What is said of the very thing the question names goes before what is said in general.
                scored.append((score * (2 if self._scopes[index] else 1), index))
        scored.sort(key=lambda one: (-one[0], one[1]))
        if not scored or scored[0][0] < minimum:
            return []
        return [self.passages[index] for _, index in scored[:limit]]
