"""The prices and other figures of a page and of its translation, compared as values (docs/dev/site-assistant.md)."""

from __future__ import annotations

import re
import unicodedata
from collections.abc import Iterator
from dataclasses import dataclass
from decimal import Decimal
from typing import Final

ENGLISH_MARK: Final[str] = ","
# What stands between thousands in any language, and what is always a decimal sign. A full stop and a comma are one
# or the other by language.
SPACES: Final[str] = " \u00a0\u2009\u202f"
ALWAYS_THOUSANDS: Final[str] = f"{SPACES}'\u2019\u066c"
ALWAYS_DECIMAL: Final[str] = "\u066b"
MARKS: Final[str] = ".,'\u2019\u066b\u066c"
NUMBER: Final[str] = rf"\d+(?:[{MARKS}]\d+|[{SPACES}]\d{{3}}(?!\d))*"
CURRENCIES: Final[dict[str, str]] = {
    "USD": "USD",
    "US$": "USD",
    "$": "USD",
    "EUR": "EUR",
    "\u20ac": "EUR",
    "GBP": "GBP",
    "\u00a3": "GBP",
}
CURRENCY: Final[str] = "|".join(re.escape(sign) for sign in CURRENCIES)
AMOUNT: Final[re.Pattern[str]] = re.compile(
    rf"(?<![\d{MARKS}])(?P<first>{NUMBER})[{SPACES}]?(?P<after>{CURRENCY})|"
    rf"(?P<before>{CURRENCY})[{SPACES}]?(?P<last>{NUMBER})(?!\w)"
)
FIGURE: Final[re.Pattern[str]] = re.compile(rf"\d+(?:[{MARKS}]\d+)*")
SPACED_FIGURE: Final[re.Pattern[str]] = re.compile(NUMBER)
# A price and its period stand in one sentence, or in one pair of brackets.
SENTENCE: Final[re.Pattern[str]] = re.compile(
    "[()\uff08\uff09\u3002\u0964\u06d4\u061f\uff1f?!;\uff1b\n]|\\.(?=\\s|$)"
)
# The words for "month" and "year" in a price, by language. Without its line here, a language has no prices to show.
PERIODS: Final[dict[str, tuple[str, str]]] = {
    "ar": (r"شهر", r"سنة|سنو|عام\b"),
    "bn": (r"মাস", r"বছর|বার্ষিক"),
    "de": (r"\b(?:monat|mtl)", r"\bjahr|\bjährlich"),
    "en": (r"\bmonth", r"\byear|\bannual"),
    "es": (r"\bmes\b|\bmensual", r"\baños?\b|\banual"),
    "fr": (r"\bmois\b|\bmensuel", r"\ban\b|\bann[ée]|\bannuel"),
    "ha": (r"\bwata\b", r"\bshekara"),
    "hi": (r"माह|महीन|मासिक", r"वर्ष|साल|वार्षिक"),
    "id": (r"\bbulan", r"\btahun"),
    "ja": (r"月", r"年"),
    "mr": (r"दरमहा|महिन|मासिक", r"वर्ष|वार्षिक"),
    "pcm": (r"\bmonth", r"\byear"),
    "pt": (r"\bm[êe]s\b|\bmensal", r"\banos?\b|\banual"),
    "ru": (r"\bмесяц|\bежемесячн", r"\bгод|\bежегодн"),
    "sw": (r"\bmwezi\b", r"\bmwaka\b"),
    "te": (r"నెల", r"ఏడాది|ఏటా|సంవత్సర"),
    "tr": (r"\bay(?:lık|da|ı)?\b", r"\byıl"),
    "ur": (r"ماہانہ|ماہ\b|مہین", r"سال"),
    "vi": (r"\btháng\b", r"\bnăm\b"),
    "zh": (r"月", r"年"),
}


@dataclass(frozen=True)
class Style:
    """How one language writes figures: the mark between thousands, its period words and the plans' names."""

    code: str
    mark: str
    plans: tuple[str, ...] = ()


@dataclass(frozen=True)
class Amount:
    """One price: the plan it is for (its place in ``Style.plans``), its value, currency and period.

    A price that cannot be read keeps its writing as its value, which no other text has.
    """

    plan: int | None
    value: Decimal | str
    currency: str
    period: str


def value(written: str, mark: str) -> Decimal | None:
    """Return the value of a number, or None for one that is not written the way the language writes it.

    Args:
        written: The number, in the digits of any script.
        mark: What the language puts between thousands.
    """
    said = "".join(str(unicodedata.digit(c)) if c.isdigit() else c for c in written)
    thousands = {c for c in said if c == mark or c in ALWAYS_THOUSANDS}
    said = "".join(c if c.isdigit() else "," if c in thousands else "." for c in said)
    whole, *rest = said.split(".")
    groups = whole.split(",")
    # Thousands in groups of three, or as in India the last three and pairs before them.
    pairs = len(groups[0]) <= 2 and all(len(group) == 2 for group in groups[1:-1])
    threes = len(groups[0]) <= 3 and all(len(group) == 3 for group in groups[1:-1])
    grouped = len(groups[-1]) == 3 and (threes or pairs) and not whole.startswith("0")
    if len(rest) > 1 or "," in "".join(rest) or len(thousands) > 1:
        return None
    if len(groups) > 1 and not grouped:
        return None
    return Decimal(".".join(["".join(groups), *rest]))


def period(sentence: str, start: int, end: int, code: str) -> str:
    """Return the period named nearest to the price at ``start`` to ``end``; nothing when none or two are."""
    near: dict[str, int] = {}
    for name, words in zip(("month", "year"), PERIODS.get(code, ()), strict=False):
        for found in re.finditer(words, sentence, re.IGNORECASE):
            away = max(start - found.end(), found.start() - end)
            near[name] = min(away, near.get(name, away))
    least = min(near.values(), default=0)
    named = [name for name, away in near.items() if away == least]
    return named[0] if len(named) == 1 else ""


def amounts(blocks: list[str], style: Style) -> list[list[Amount]]:
    """Return the prices of each block. A block that is a plan's name says whose the prices under it are."""
    found: list[list[Amount]] = []
    under: int | None = None
    for block in blocks:
        if block in style.plans:
            under = style.plans.index(block)
        found.append([])
        for sentence in SENTENCE.split(block):
            for one in AMOUNT.finditer(sentence):
                named = [n for n, name in enumerate(style.plans) if name in sentence]
                written = one["first"] or one["last"]
                read = value(written, style.mark)
                found[-1].append(
                    Amount(
                        plan=named[0] if len(named) == 1 else under,
                        value=f"{style.code}: {written}" if read is None else read,
                        currency=CURRENCIES[one["after"] or one["before"]],
                        period=period(sentence, *one.span(), style.code),
                    )
                )
    return found


def readings(block: str, mark: str) -> Iterator[list[set[Decimal | str]]]:
    """Yield what the figures of a block that are no prices can mean, with and without a space between thousands."""
    rest = AMOUNT.sub(" ", block)
    for pattern in (FIGURE, SPACED_FIGURE):
        # The pages keep the English full stop of a measurement in every language.
        yield [
            {read for m in (mark, ENGLISH_MARK) if (read := value(written, m)) is not None}
            or {written}
            for written in pattern.findall(rest)
        ]


def same_figures(block: str, other: str, mark: str) -> bool:
    """Return True when a translated block states the figures of the English one, in any order.

    Args:
        block: The English block.
        other: The translated one.
        mark: What its language puts between thousands.
    """
    english = [
        read if (read := value(written, ENGLISH_MARK)) is not None else written
        for written in FIGURE.findall(AMOUNT.sub(" ", block))
    ]
    for figures in readings(other, mark):
        left = list(figures)
        for figure in english:
            match = next((one for one in left if figure in one), None)
            if match is None:
                break
            left.remove(match)
        else:
            if not left:
                return True
    return False


def agree(english: list[str], style: Style, other: list[str], other_style: Style) -> bool:
    """Return True when a translation states the prices and figures of the English text, block by block.

    Args:
        english: The English blocks.
        style: How English writes figures.
        other: The translated blocks, as many.
        other_style: How their language writes figures.
    """
    prices = amounts(english, style)
    if any(prices) and other_style.code not in PERIODS:
        return False
    return prices == amounts(other, other_style) and all(
        same_figures(one, two, other_style.mark) for one, two in zip(english, other, strict=True)
    )
