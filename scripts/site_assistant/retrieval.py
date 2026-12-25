"""Search over the public site and docs for the site assistant (docs/dev/site-assistant.md)."""

from __future__ import annotations

import html
import importlib.util
import math
import re
import sys
from collections import Counter
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path
from typing import Any, Final

from amounts import commands

# What the published site leaves out (mkdocs.yml exclude_docs), and the release notes, whose old
# facts would be answered as current ones.
EXCLUDED: Final[tuple[str, ...]] = ("dev", "overrides", "releases")
CHUNK_CHARS: Final[int] = 1500
WORD: Final[re.Pattern[str]] = re.compile(r"[a-z0-9]+")
HEADING: Final[re.Pattern[str]] = re.compile(r"^#{1,3}\s+(.*)$")
# Only real tags: a placeholder such as ``<version>`` in a command is part of the text.
MARKUP: Final[re.Pattern[str]] = re.compile(
    r"<!--.*?-->|</?(?:a|p|br|div|span|img|code|pre|b|i|em|strong|table|thead|tbody|tr|td|th|ul|ol|li|"
    r"details|summary|kbd|sub|sup|figure|video|source|picture|bdi|h[1-6])\b[^>]*>|"
    r"\{[^}\n]*\}|!\[[^\]]*\]\([^)]*\)",
    re.DOTALL,
)
# A place the website builder fills; text with one left in is not what the site says.
UNFILLED: Final[re.Pattern[str]] = re.compile(r"\[\[[A-Za-z_][\w:.-]*\]\]|(?<!\$)\{\{[^}\n]*\}\}")
# The English pages of the site: the builder's own renderer, the address, the name the passages carry.
SITE_PAGES: Final[tuple[tuple[str, str, str], ...]] = (
    ("render_next", "/", "Ragon website"),
    ("render_companies", "/en/companies/", "Ragon for companies"),
    ("render_privacy", "/en/privacy/", "Ragon privacy"),
)
# Navigation, UI buttons ("Copy") and sample sessions: not statements about the product.
SKIPPED_TAGS: Final[frozenset[str]] = frozenset(
    {"header", "footer", "nav", "script", "style", "svg", "head", "button"}
)
SKIPPED_SECTIONS: Final[frozenset[str]] = frozenset({"hero-demo", "docs-map"})
# The animated samples: made-up sessions and their output, which must not be answered as facts.
SAMPLE_CLASS: Final[str] = "demo-window"
# A question on one of these subjects is given the named sections whatever the search ranks: word matching
# alone misses them. The sections are the site's own, so their texts arrive as the site is built.
TOPICS: Final[tuple[tuple[re.Pattern[str], tuple[str, ...]], ...]] = tuple(
    (re.compile(rf"\b(?:{words})", re.IGNORECASE), urls)
    for words, urls in (
        (
            r"pric|cost|pay|paid|fees?\b|charg|cheap|expensive|plans?\b|business|enterprise|community|"
            r"support plan|sla\b|reply|respond|response time|how many nodes|node limit|bill|invoic|discount|"
            r"refund|trial|quote|contract|subscri|licen|compan|"
            r"how much\b(?![^?]*\b(?:memory|ram|disk|space|storage|vram)\b)|"
            r"buy\b|order\b|purchas|free\b(?![^?]*\b(?:disk|space|storage|memory|ram)\b)|"
            r"open[- ]source|worth\b|money\b|per[- ]token|preinstall|sell\b|"
            r"contact|talk to|speak\b|lts\b|long[- ]term|lifecycle|certif|soc ?2|iso ?27001|hipaa",
            (
                "/en/companies/",
                "/en/companies/#plans",
                "/en/companies/#replies",
                "/en/companies/#procurement",
                "/en/companies/#lifecycle",
                "/en/companies/#trust",
            ),
        ),
        (
            r"sign.?in|log.?in|sso\b|single sign|oidc|openid|saml|ldap|active directory|scim|kerberos|"
            r"entra|azure|okta|keycloak|auth0|ping\b|adfs|google workspace|idp\b|identity provider|"
            r"accounts?\b|roles?\b",
            ("/en/companies/#features",),
        ),
        (
            r"air.?gap|offline|disconnected|without (?:the )?internet",
            ("/en/companies/#deployment",),
        ),
        (
            r"hardware|machine|computer|memory|ram\b|gpu|chip|spark|apple|mac\b|macs\b|windows|linux|amd|"
            r"strix|run on|runs? it|requirement|platform|disk|storage",
            ("/#platforms",),
        ),
        (
            r"telemetry|privacy|private|send|sent|leaves?\b|leaving|collect|phon(?:e|es|ing).?home|"
            r"tracking|audit|verify|(?:my|our) (?:code|data|prompts?|files?|e?mail|repos)",
            ("/en/privacy/#ragon", "/en/companies/#trust"),
        ),
        (
            r"users?\b|people|concurren|at once|same time|simultaneous|team\b",
            ("/en/companies/#sizing",),
        ),
        (
            r"fast|faster|speed|slow|tok(?:/s|ens? (?:per|a) sec)|tps\b|benchmark|throughput|latenc|"
            r"first[- ]token|prefill|decode|performan",
            ("/#benchmarks", "/#fit", "/#faq"),
        ),
        (
            r"fit\.sh|fit\.ps1|fit check|will it run|good enough|before install|"
            r"check (?:if |whether )?(?:my |our |the |a )?(?:computer|machine|pc|mac|laptop|hardware|box)",
            ("/#fit",),
        ),
    )
)
# What leaves the machine, taken whole from the documentation when the service starts, never written here.
# It goes with every question that is not plainly about something else.
PRIVACY_BLOCK: Final[tuple[tuple[str, str], ...]] = (
    ("reference/privacy.md", "What reaches the network, and when"),
    ("reference/privacy.md", "What Ragon switches off"),
    ("reference/privacy.md", "Air-gapped sessions"),
    ("nodes/remote.md", "Away from home"),
    ("nodes/remote.md", "What does this change about privacy?"),
)
# Pages whose statements about the egress audit and data-leak caveats join the block.
AUDIT_PAGES: Final[tuple[str, ...]] = ("nodes/mac.md",)
PRIVACY_NOTES: Final[tuple[tuple[str, str, str], ...]] = (
    ("community/faq.md", "Search query context", "fragments of your context"),
    (
        "apps/messengers/telegram.md",
        "Unencrypted messenger answers",
        "Answers can include what the agent reads",
    ),
)
ABOUT_PRIVACY: Final[re.Pattern[str]] = re.compile(
    r"\b(?:priva|send|sent|leav|telemetry|collect|track|phon(?:e|es|ing).?home|"
    r"(?:my|our) (?:code|data|e?mail|prompts?|files?|repos)|source code|"
    r"internet|network|wifi|wi-fi|port 8000|cloud|server|upload|offline|air.?gap|disconnect|"
    r"remote|away|travel|relay|search|online|e?mail|gmail|calendar|drive\b|"
    r"messenger|telegram|discord|signal\b|matrix|kakao|wechat|updat|download|audit|verify|encrypt|secur|safe)",
    re.IGNORECASE,
)
# A question on one of these is also given these sections of the documentation.
SECTIONS: Final[tuple[tuple[re.Pattern[str], str, tuple[str, ...]], ...]] = tuple(
    (re.compile(rf"\b(?:{words})", re.IGNORECASE), page, headings)
    for words, page, headings in (
        (
            r"sign.?in|log.?in|sso\b|single sign|oidc|openid|saml|ldap|active directory|scim|"
            r"entra|azure|okta|keycloak|auth0|ping\b|adfs|google workspace|idp\b|identity provider",
            "nodes/enterprise-sign-in.md",
            (
                "Enterprise sign-in",
                "Entra ID and Okta",
                "The modes",
                "What a security team should know",
            ),
        ),
        (
            r"sign.?in|log.?in|sso\b|single sign|oidc|openid|entra|azure|okta|keycloak|auth0|ping\b|"
            r"adfs|google workspace|idp\b|identity provider",
            "apps/web.md",
            ("Signing in",),
        ),
        (
            r"password|passphrase|credential|forgot|reset|locked.?out",
            "nodes/accounts.md",
            ("A forgotten password", "Admin commands"),
        ),
        (
            r"password|passphrase|credential|forgot|reset",
            "reference/admin.md",
            ("`ragon-admin node user reset`",),
        ),
        (
            r"client|connect|laptop|notebook|workstation|desktop pc|join|pair\b",
            "get-started/system-requirements.md",
            ("Connect to a node as a client",),
        ),
        (
            r"disk|space|storage|32 ?gi?b|36 ?gi?b|48 ?gi?b|64 ?gi?b|128 ?gi?b|"
            r"(?:how much|minimum) (?:memory|ram)|system requirement",
            "get-started/system-requirements.md",
            ("What you need", "Memory tiers and 32 GiB refusal"),
        ),
        (
            r"fit\.sh|fit\.ps1|fit check|will it run|good enough|before install|"
            r"check (?:if |whether )?(?:my |our |the |a )?(?:computer|machine|pc|mac|laptop|hardware|box)",
            "get-started/will-it-run.md",
            ("Will it run on your machine?", "Run the check"),
        ),
        (
            r"offboard|leaver|lose[sd]? (?:their )?access|let go\b|fired\b|resign|terminat\w+|"
            r"laid off|layoff|dismiss\w+|ex-employ\w+|former (?:staff|employee|colleague|member|worker)|"
            r"(?:leav\w+|left|quits?) (?:the )?(?:company|firm|team|organi[sz]ation)|locked out",
            "nodes/enterprise-sign-in.md",
            ("Offboarding by the re-check", "What a security team should know"),
        ),
        (r"website|web site|cookie|track", "reference/privacy.md", ("This website",)),
        (
            r"admin|watch|manager|supervisor|monitor\b|secretly|snoop",
            "nodes/remote-sessions.md",
            ("Driving a session from another machine",),
        ),
        (
            r"revoke|lost|stolen|missing|misplaced|unpair|kick off|cut off",
            "nodes/accounts.md",
            ("A lost or stolen phone",),
        ),
        (
            r"revoke|lost|stolen|missing|misplaced|unpair|kick off|cut off",
            "nodes/remote.md",
            ("How do I set it up?",),
        ),
    )
)
# Who makes Ragon is said in the site's footer, which is otherwise not read.
MAKER: Final[re.Pattern[str]] = re.compile(
    r"\bwho\b.{0,30}\b(?:behind|makes?|made|owns?|are you)|\bcompany behind\b|\bdreamference\b|\bvendor\b|"
    r"\b(?:which|what) (?:firm|company|team|organization|organisation) (?:built|builds|makes|made|develops|developed|created)\b",
    re.IGNORECASE,
)
STOP: Final[frozenset[str]] = frozenset(
    "a an and are as at be been but by can could did do does for from had has have how i if in into is it its "
    "me my of on or our so some than that the their them then there these they this those to us was we were "
    "what when where which who why will with would you your about tell please".split()
)


@dataclass(frozen=True)
class Passage:
    """One piece of a public page."""

    title: str
    url: str
    text: str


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
    """Cut a built page at its own sections and headings; a table row names its columns."""

    def __init__(self, url: str, name: str) -> None:
        super().__init__()
        self.url, self.name = url, name
        self.passages: list[Passage] = []
        self._skipped: list[str] = []
        self._anchor = ""
        self._section = ""
        self._title = name
        self._text: list[str] = []
        self._heading: list[str] | None = None
        self._level = ""
        self._head: list[str] = []
        self._row: list[str] | None = None
        self._planned = False

    def flush(self) -> None:
        """Close the running passage."""
        lines = [" ".join(line.split()) for line in "".join(self._text).split("\n")]
        self._text.clear()
        url = f"{self.url}#{self._anchor}" if self._anchor else self.url
        chunk = ""
        for line in filter(None, lines):
            if chunk and len(chunk) + len(line) >= CHUNK_CHARS:
                self.passages.append(Passage(self._title, url, chunk))
                chunk = ""
            chunk = f"{chunk}\n{line}" if chunk else line
        if chunk:
            self.passages.append(Passage(self._title, url, chunk))

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        """Track skipped parts, sections, headings and table rows."""
        given = dict(attrs)
        if self._skipped:
            # A check mark is a picture; its label says what the cell says.
            if tag == "svg" and given.get("role") == "img":
                self._add(given.get("aria-label") or "")
            if tag == self._skipped[-1]:
                self._skipped.append(tag)
            return
        sample = SAMPLE_CLASS in (given.get("class") or "").split()
        if sample or tag in SKIPPED_TAGS or given.get("id") in SKIPPED_SECTIONS:
            if tag == "svg" and given.get("role") == "img":
                self._add(given.get("aria-label") or "")
            self._skipped.append(tag)
        elif tag in ("section", "h1", "h2", "h3", "summary", "details"):
            self.flush()
            if tag in ("section", "h2") and given.get("id"):
                self._anchor = str(given["id"])
            if tag == "section":
                self._section, self._title = "", self.name
            if tag in ("h1", "h2", "h3", "summary"):
                self._heading, self._level = [], tag
        elif tag == "span" and given.get("data-release"):
            self._planned = True
        elif tag == "br":
            self._add(" ")
        elif tag == "table":
            self._head = []
        elif tag == "tr":
            self._row = []
        elif tag in ("td", "th") and self._row is not None:
            self._row.append("")

    def handle_endtag(self, tag: str) -> None:
        """Close what ``handle_starttag`` opened."""
        if self._skipped:
            if tag == self._skipped[-1]:
                self._skipped.pop()
            return
        if tag == "span":
            if self._planned:
                # The site's own note: a row marked with a release is planned and not in Ragon yet.
                self._planned = False
                self._add(" (planned, not in Ragon yet)")
            self._add(" ")
        if self._heading is not None and tag == self._level:
            heading = " ".join("".join(self._heading).split())
            self._heading = None
            if tag in ("h1", "h2"):
                self._section = heading
            parts = [self.name, self._section, heading if heading != self._section else ""]
            self._title = ": ".join(part for part in parts if part)
            self._add(f"{heading}\n")
        elif tag == "tr" and self._row is not None:
            cells = [" ".join(cell.split()) for cell in self._row]
            self._row = None
            if not self._head:
                self._head = cells
            elif len(cells) == len(self._head):
                pairs = "; ".join(
                    f"{name}: {value}" for name, value in zip(self._head[1:], cells[1:])
                )
                self._add(f"{cells[0]}. {pairs}\n")
            else:
                self._add(" ".join(cells) + "\n")
        elif tag in ("p", "li", "div", "details", "summary"):
            self._add("\n")

    def handle_data(self, data: str) -> None:
        """Keep the visible text."""
        if not self._skipped:
            self._add(data)

    def _add(self, data: str) -> None:
        if self._heading is not None:
            self._heading.append(data)
        elif self._row is not None:
            if self._row:
                self._row[-1] += data
        else:
            self._text.append(data)


def doc_url(relative: Path) -> str:
    """Return the published address of one documentation page."""
    stem = relative.with_suffix("")
    parts = stem.parts[:-1] if stem.name == "index" else stem.parts
    return "/docs/" + "".join(f"{part}/" for part in parts)


def section(markdown: str, heading: str) -> str:
    """Return the text under one heading, up to the next heading; a heading that is gone stops the service."""
    body: list[str] | None = None
    target_level = 0
    for line in markdown.splitlines():
        found = re.match(r"^(#{1,4})\s+(.*)$", line)
        if found:
            level = len(found.group(1))
            if body is not None:
                if level <= target_level:
                    break
                body.append(line)
                continue
            if MARKUP.sub("", found.group(2)).strip() == heading:
                body = []
                target_level = level
        elif body is not None:
            body.append(line)
    if body is None:
        raise ValueError(f"the documentation has no section {heading!r}")
    return MARKUP.sub(" ", "\n".join(labelled(body))).strip()


def labelled(lines: list[str]) -> list[str]:
    """Return the lines with each table row as its own statement, every cell under its column's name."""
    said: list[str] = []
    names: list[str] = []
    for line in lines:
        if not line.lstrip().startswith("|"):
            names = []
            said.append(line)
            continue
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if not names:
            names = cells
        elif not all(set(cell) <= set("-: ") for cell in cells):
            if len(cells) == len(names):
                pairs = "; ".join(f"{name}: {cell}" for name, cell in zip(names[1:], cells[1:]))
                said.append(f"- {cells[0]}. {pairs}")
            else:
                said.append(line)
    return said


class SiteIndex:
    """BM25 over the public pages' passages; nothing outside ``docs/`` and the built English pages."""

    def __init__(
        self,
        passages: list[Passage],
        block: list[Passage] | None = None,
        sections: list[tuple[re.Pattern[str], Passage]] | None = None,
    ) -> None:
        self.block = block or []
        self.sections = sections or []
        for passage in [*passages, *self.block, *(one for _, one in self.sections)]:
            if UNFILLED.search(f"{passage.title} {passage.text}"):
                raise ValueError(f"unfilled place in the passage {passage.title!r} ({passage.url})")
        self.passages = passages
        # Every command the public texts name: an answer may write no other.
        every = [*passages, *self.block, *(one for _, one in self.sections)]
        self.commands = commands("\n".join(f"{p.title}\n{p.text}" for p in every))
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
        """Build the index from a checkout's public docs and the English pages as the site shows them.

        Args:
            root: The repository root.

        Returns:
            The index.
        """
        passages: list[Passage] = []
        docs = root / "docs"
        for path in sorted(docs.rglob("*.md")):
            relative = path.relative_to(docs)
            # A link out of docs/ would put a file that is not public into the index.
            if relative.parts[0] in EXCLUDED or not path.resolve().is_relative_to(docs.resolve()):
                continue
            passages.extend(cls.split(path.read_text(encoding="utf-8"), doc_url(relative)))
        module = site_builder(root)
        builder = module.WebsiteBuilder
        languages = builder.languages()
        english = next(one for one in languages if one["code"] == "en")
        pages: list[tuple[str, str, str]] = [
            (getattr(builder, render)(english, languages), url, name)
            for render, url, name in SITE_PAGES
        ]
        # The panel's own privacy text is on the page only when the panel is, which is when this runs.
        note = (module.NEXT_SRC_DIR / "assist" / "privacy.html").read_text(encoding="utf-8")
        if not builder.assist_enabled():
            filled = builder.fill_page(note, english, languages, "/en/privacy/")
            pages.append((filled, "/en/privacy/", "Ragon privacy"))
        for page, url, name in pages:
            reader = PageReader(url, name)
            reader.feed(page)
            reader.flush()
            passages.extend(reader.passages)

        def piece(page: str, heading: str, text: str) -> Passage:
            return Passage(f"{heading} ({page})", doc_url(Path(page)), text)

        def read(page: str) -> str:
            return (docs / page).read_text(encoding="utf-8")

        block = [
            piece(page, heading, section(read(page), heading)) for page, heading in PRIVACY_BLOCK
        ]
        for page in AUDIT_PAGES:
            said = [
                part
                for part in re.split(r"\n\s*\n|\n(?=- )", read(page))
                if "egress audit" in part.lower() and not part.startswith("#")
            ]
            if not said:
                raise ValueError(f"the documentation has no egress audit statement in {page!r}")
            block.append(piece(page, "Egress audit", MARKUP.sub(" ", "\n".join(said)).strip()))
        for page, label, needle in PRIVACY_NOTES:
            said = [
                part
                for part in re.split(r"\n\s*\n", read(page))
                if needle.lower() in part.lower() and not part.lstrip().startswith("#")
            ]
            if not said:
                raise ValueError(f"the documentation has no {needle!r} note in {page!r}")
            block.append(piece(page, label, MARKUP.sub(" ", "\n".join(said)).strip()))
        sections = [
            (pattern, piece(page, heading, section(read(page), heading)))
            for pattern, page, headings in SECTIONS
            for heading in headings
        ]
        footer = re.findall(r"<footer.*?</footer>", pages[0][0], re.DOTALL)
        said = [
            " ".join(html.unescape(line).split())
            for line in re.sub(r"<[^>]+>", "\n", "".join(footer)).split("\n")
            if "Dreamference" in line
        ]
        if said:
            text = "\n".join(dict.fromkeys(said))
            sections.append((MAKER, Passage("Ragon website: who makes Ragon", "/", text)))
        return cls(passages, block, sections)

    @staticmethod
    def split(markdown: str, url: str) -> list[Passage]:
        """Cut one page at its headings into passages of at most ``CHUNK_CHARS`` characters."""
        passages: list[Passage] = []
        page_title = ""
        title = ""
        lines: list[str] = []

        def flush() -> None:
            text = MARKUP.sub(" ", "\n".join(lines)).strip()
            lines.clear()
            for start in range(0, len(text), CHUNK_CHARS):
                passages.append(Passage(title or url, url, text[start : start + CHUNK_CHARS]))

        for line in markdown.splitlines():
            found = HEADING.match(line)
            if not found:
                lines.append(line)
                continue
            flush()
            heading = MARKUP.sub("", found.group(1)).replace("`", "").strip()
            page_title = page_title or heading
            title = heading if heading == page_title else f"{page_title}: {heading}"
        flush()
        return passages

    def facts(self, query: str) -> list[Passage]:
        """Return the fixed passages of the subjects the question touches, in the site's order.

        Args:
            query: The question in English.

        Returns:
            The passages of those sections; empty when the question touches none.
        """
        wanted = {url for pattern, urls in TOPICS if pattern.search(query) for url in urls}
        found = [passage for passage in self.passages if passage.url in wanted]
        extra = [
            passage
            for pattern, passage in self.sections
            if pattern.search(query) and passage not in found
        ]
        return found + extra

    def privacy(self, query: str, matched: bool) -> list[Passage]:
        """Return the block on what leaves the machine, unless the question is plainly about something else.

        Args:
            query: The question in English.
            matched: Whether anything else was found for it; a question nothing matches gets no block.

        Returns:
            The block's passages, or none.
        """
        if ABOUT_PRIVACY.search(query):
            return self.block
        prices, hardware = TOPICS[0][0], TOPICS[3][0]
        if not matched or prices.search(query) or hardware.search(query):
            return []
        return self.block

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
        scored.sort(reverse=True)
        if not scored or scored[0][0] < minimum:
            return []
        return [self.passages[index] for _, index in scored[:limit]]
