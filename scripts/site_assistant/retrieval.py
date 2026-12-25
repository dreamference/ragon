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
# The front page's sections that state facts. The others are headlines ("Nothing leaves the machine"),
# comparisons and samples, which leave their exceptions out; so does the privacy page's section on the program.
FRONT_SECTIONS: Final[frozenset[str]] = frozenset(
    {"fit", "benchmarks", "platforms", "faq", "companies"}
)
# Sentences of the pages that say more than is true, or are true of one feature and read as if of all of Ragon,
# with their tracker issues. A passage that holds one is left
# out. When a page is put right, a test fails until its line here is gone.
BLANKET: Final[dict[str, int]] = {
    "With /airgapped on, all of it is off": 3267,
    "/airgapped on turns all of it off": 3267,
    "sends nothing to us or to anyone else": 3628,
    "Ragon sends nothing:": 3628,
    "Nothing leaves the machine. The app has": 3628,
    "Nothing leaves your machine. The summaries": 3628,
    "Nothing leaves the machine: the shared store": 3628,
    "Nothing is sent anywhere": 3628,
}
MAIL_LINK: Final[str] = "companies-mail"
SKIPPED_TAGS: Final[frozenset[str]] = frozenset(
    {"header", "footer", "nav", "script", "style", "svg", "head", "button"}
)
# The documentation on prices, privacy and hardware: with the site's pages it is offered for every question.
CORE_DOCS: Final[tuple[str, ...]] = (
    "reference/privacy.md",
    "get-started/system-requirements.md",
    "get-started/will-it-run.md",
    "community/faq.md",
    "nodes/remote.md",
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

    def whole(self) -> str:
        """Return the section's text."""
        return "\n\n".join(self.blocks)

    def pieces(self) -> list[tuple[int, ...]]:
        """Return the passages to cut, each as the numbers of its blocks.

        A short section is one passage, so that no condition or exception is cut off. A longer one gives each
        table row together with the paragraph before the table, and the whole; only a very long one is cut,
        between paragraphs.
        """
        every = tuple(range(len(self.blocks)))
        length = len(self.whole())
        if length <= SECTION_CHARS:
            return [every] if " " in self.whole() else []
        first = min(self.rows, default=0)
        before = (first - 1,) if first else ()
        found: list[tuple[int, ...]] = [(*before, row) for row in sorted(self.rows)]
        if length <= WHOLE_CHARS:
            return [*found, every]
        group: tuple[int, ...] = ()
        for number in every:
            if number in self.rows:
                continue
            if group and sum(len(self.blocks[n]) for n in (*group, number)) > SECTION_CHARS:
                found.append(group)
                group = ()
            group = (*group, number)
        return [*found, group] if group else found

    def passage(self, piece: tuple[int, ...]) -> Passage:
        """Return one passage of the section."""
        return Passage(self.title, self.url, "\n\n".join(self.blocks[number] for number in piece))

    def digits(self) -> list[int]:
        """Return the digits of the text, sorted: a translation states the same figures."""
        return sorted(unicodedata.digit(one) for one in self.whole() if one.isdigit())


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

    def block(self, row: bool = False) -> None:
        """Close the running paragraph, heading text or table row."""
        said = re.sub(r" +([,.;:)])", r"\1", " ".join("".join(self._text).split()))
        self._text.clear()
        if said:
            section = self.sections[-1][1]
            if row:
                section.rows.add(len(section.blocks))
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
            self._add(" ")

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
            cells = [" ".join(cell.split()) for cell in self._row]
            self._row = None
            if not self._head:
                self._head = cells
            elif len(cells) > 1:
                self._text.append(labelled(self._head, cells))
                self.block(row=True)
        elif tag in ("p", "li", "div", "pre") and self._row is None and self._heading is None:
            self.block()
        elif tag in ("p", "li", "div", "span"):
            self._add(" ")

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

    def __init__(self, passages: list[Passage]) -> None:
        for passage in passages:
            for one in (passage, *passage.local.values()):
                if UNFILLED.search(f"{one.title} {one.text}"):
                    raise ValueError(f"unfilled place in the passage {one.title!r} ({one.url})")
        self.passages = passages
        self.core = [passage for passage in passages if passage.core]
        self._terms = [Counter(self.words(f"{p.title} {p.title} {p.text}")) for p in passages]
        self._lengths = [sum(counts.values()) for counts in self._terms]
        self._average = (sum(self._lengths) / len(self._lengths)) if passages else 1.0
        self._frequency: Counter[str] = Counter()
        for counts in self._terms:
            self._frequency.update(counts.keys())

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
                passages.extend(replace(part.passage(piece), core=core) for piece in part.pieces())
        return cls([one for one in passages if not any(said in one.text for said in BLANKET)])

    @classmethod
    def site(cls, root: Path) -> list[Passage]:
        """Return the passages of the site's own pages, each with its text in the site's other languages.

        A page whose sections do not line up with the English page, and a section with other figures, is left
        out for that language: the visitor is shown the English text.
        """
        module = site_builder(root)
        builder = module.WebsiteBuilder
        languages = builder.languages()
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
            return [
                section for anchor, section in reader.sections if path or anchor in FRONT_SECTIONS
            ]

        passages: list[Passage] = []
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
            for number, section in enumerate(english):
                same = {
                    code: sections[number]
                    for code, sections in others.items()
                    if sections[number].digits() == section.digits()
                }
                for piece in section.pieces():
                    local = {code: other.passage(piece) for code, other in same.items()}
                    passages.append(replace(section.passage(piece), core=True, local=local))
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
        joint = ""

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
                joint = "\n"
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
                        names = row
                    elif not all(set(cell) <= set("-: ") for cell in row):
                        section = sections[-1]
                        section.rows.add(len(section.blocks))
                        section.blocks.append(labelled(names, row))
                elif line.strip():
                    add(
                        " ".join(line.split()),
                        hangs=bool(HANGING.match(line))
                        and not (joint == " " and line[0] == " " and not ITEM.match(line)),
                    )
                    names, joint = [], " "
                elif joint:
                    joint = ""
        return [section for section in sections if section.blocks]

    def search(self, query: str, limit: int = 8, minimum: float = 1.5) -> list[Passage]:
        """Return the best passages for a query, or nothing when none is close enough.

        Args:
            query: The question or its English search words.
            limit: The most passages to return.
            minimum: The score the best passage needs; below it the question is not about the site.

        Returns:
            Passages, best first.
        """
        terms = set(self.words(query))
        count = len(self.passages)
        scored: list[tuple[float, int]] = []
        for index, counts in enumerate(self._terms):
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
                scored.append((score, index))
        scored.sort(key=lambda one: (-one[0], one[1]))
        if not scored or scored[0][0] < minimum:
            return []
        return [self.passages[index] for _, index in scored[:limit]]
