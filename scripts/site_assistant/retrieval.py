"""Search over the public site and docs for the site assistant (docs/dev/site-assistant.md)."""

from __future__ import annotations

import json
import math
import re
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Final

# What the published site leaves out (mkdocs.yml exclude_docs), and the release notes, whose old
# facts would be answered as current ones.
EXCLUDED: Final[tuple[str, ...]] = ("dev", "overrides", "releases")
CHUNK_CHARS: Final[int] = 1500
FRONT_WEIGHT: Final[float] = 0.6
WORD: Final[re.Pattern[str]] = re.compile(r"[a-z0-9]+")
HEADING: Final[re.Pattern[str]] = re.compile(r"^#{1,3}\s+(.*)$")
MARKUP: Final[re.Pattern[str]] = re.compile(r"<[^>]+>|\{[^}\n]*\}|!\[[^\]]*\]\([^)]*\)")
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


class SiteIndex:
    """BM25 over the public pages' passages; nothing outside ``docs/`` and the English site strings."""

    def __init__(self, passages: list[Passage]) -> None:
        self.passages = passages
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
        """Build the index from a checkout's public docs and English site strings.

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
            stem = relative.with_suffix("")
            parts = stem.parts[:-1] if stem.name == "index" else stem.parts
            url = "/docs/" + "".join(f"{part}/" for part in parts)
            passages.extend(cls.split(path.read_text(encoding="utf-8"), url))
        website = root / "website" / "i18n"
        files = [website / "en.json", *sorted((website / "next").glob("*/en.json"))]
        for path in files:
            if not path.is_file() or path.parent.name == "assist":
                continue
            strings = json.loads(path.read_text(encoding="utf-8"))
            text = " ".join(MARKUP.sub(" ", value) for value in strings.values())
            name = "" if path.parent.name == "i18n" else f" ({path.parent.name})"
            for start in range(0, len(text), CHUNK_CHARS):
                passages.append(
                    Passage(f"Ragon website{name}", "/", text[start : start + CHUNK_CHARS])
                )
        return cls(passages)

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

    def search(self, query: str, limit: int = 4, minimum: float = 1.5) -> list[Passage]:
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
                # A page of the docs says it better than a run of the front page's strings.
                score *= FRONT_WEIGHT if self.passages[index].url == "/" else 1.0
                scored.append((score, index))
        scored.sort(reverse=True)
        if not scored or scored[0][0] < minimum:
            return []
        return [self.passages[index] for _, index in scored[:limit]]
