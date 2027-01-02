"""The prices and other figures of a page and of its translation, compared as values (docs/dev/site-assistant.md).

A price is read by one written grammar: the figure, its currency and its period, in the words the pages have for
them in each language. Whatever that grammar does not read is no price, and the English text is shown.
"""

from __future__ import annotations

import re
import unicodedata
from collections import Counter
from dataclasses import dataclass, replace
from decimal import Decimal
from functools import cache
from typing import Final, NamedTuple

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
MONEY: Final[str] = (
    rf"(?P<money>(?P<first>{NUMBER})[{SPACES}]?(?P<after>{CURRENCY})|"
    rf"(?P<before>{CURRENCY})[{SPACES}]?(?P<last>{NUMBER}))"
)
# The words around a price inside a sentence start where a word does.
NO_WORD: Final[str] = r"(?<!\w)"
# Where a sentence with a price ends.
END: Final[str] = r"(?=$|\.(?:\s|$)|[\u3002\u0964\u06d4])"
# A plan is named in the sentence of its price, or in the pair of brackets.
SENTENCE: Final[re.Pattern[str]] = re.compile(
    "[()\uff08\uff09\u3002\u0964\u06d4\u061f\uff1f?!;\uff1b\n]|\\.(?=\\s|$)"
)


@dataclass(frozen=True)
class Phrases:
    """All the ways the pages write a price in one language. ``#`` is the price in each.

    Args:
        month: The price of a month.
        year: The price of a year.
        least: A price from which the plan's price starts, around one of the two.
        whole: The sentences that start with these words. A paragraph of the price alone is always read.
        inside: The words around a price inside a longer sentence, up to its end.
    """

    month: str
    year: str
    least: str
    whole: tuple[str, ...]
    inside: tuple[str, ...]


# Without its line here, a language has no prices to show: the English text is shown.
PRICES: Final[dict[str, Phrases]] = {
    "ar": Phrases(
        "# في الشهر",
        "# في السنة",
        "ابتداءً من #",
        ("بالفوترة السنوية (#)",),
        ("مع الدعم، مقابل #", "لمدة سنة واحدة، بسعر #"),
    ),
    "bn": Phrases(
        "মাসে #",
        "বছরে #",
        "# থেকে",
        ("বছরে বিল (#)",),
        ("সাপোর্টসহ, #", "বছরে বিল করা হয়, # হারে"),
    ),
    "de": Phrases(
        "# im Monat",
        "# im Jahr",
        "ab #",
        ("Jährlich abgerechnet (#)",),
        ("mit Support, für #", "für eine Laufzeit von einem Jahr abgerechnet, zu #"),
    ),
    "en": Phrases(
        "# a month",
        "# a year",
        "from #",
        ("Billed yearly (#)",),
        ("with support, for #", "for a term of one year, at #"),
    ),
    "es": Phrases(
        "# al mes",
        "# al año",
        "desde #",
        ("Facturación anual (#)",),
        ("con soporte, por #", "por un periodo de un año, a #"),
    ),
    "fr": Phrases(
        "# par mois",
        "# par an",
        "à partir de #",
        ("Facturé à l'année (#)",),
        ("avec support, pour #", "pour une durée d'un an, à #"),
    ),
    "ha": Phrases(
        "# a wata",
        "# a shekara",
        "daga #",
        ("Ana biya duk shekara (#)",),
        ("tare da taimako, a kan #", "na wa'adin shekara ɗaya, a kan #"),
    ),
    "hi": Phrases(
        "# प्रति माह",
        "# प्रति वर्ष",
        "# से",
        ("बिल सालाना (#)",),
        ("सपोर्ट के साथ, # में", "सालाना बनता है, # की दर से"),
    ),
    "id": Phrases(
        "# per bulan",
        "# per tahun",
        "mulai #",
        ("Ditagih per tahun (#)",),
        ("dengan dukungan, seharga #", "untuk jangka satu tahun, seharga #"),
    ),
    "ja": Phrases(
        "月額 #",
        "年額 #",
        "# から",
        ("年払い\uff08#\uff09",),
        ("サポート付きで#", "は1年間の契約期間に対する年払いで、# です"),
    ),
    "mr": Phrases(
        "दरमहा #",
        "वार्षिक #",
        "# पासून",
        ("वार्षिक बिल (#)",),
        ("समर्थनासह, # मध्ये", "मुदतीसाठी # दराने आकारले जाते"),
    ),
    "pcm": Phrases(
        "# for each month",
        "# for each year",
        "from #",
        ("Dem go charge am for year (#)", "na #", "e dey start #"),
        ("with support, na #", "for year for term of one year, at #"),
    ),
    "pt": Phrases(
        "# por mês",
        "# por ano",
        "a partir de #",
        ("Cobrado por ano (#)",),
        ("com suporte, por #", "por um período de um ano, a #"),
    ),
    "ru": Phrases(
        "# в месяц",
        "# в год",
        "от #",
        ("Оплата за год (#)",),
        ("с поддержкой, за #", "на срок в один год по цене #"),
    ),
    "sw": Phrases(
        "# kwa mwezi",
        "# kwa mwaka",
        "kuanzia #",
        ("Inatozwa kwa mwaka (#)",),
        ("pamoja na msaada, kwa #", "kwa kipindi cha mwaka mmoja, kwa #"),
    ),
    "te": Phrases(
        "నెలకు #",
        "ఏడాదికి #",
        "# నుంచి",
        ("ఏటా బిల్లు (#)",),
        ("సపోర్ట్\u200cతో సహా, #", "ఏటా బిల్ అవుతుంది: #"),
    ),
    "tr": Phrases(
        "aylık #",
        "yıllık #",
        "#'den başlayan",
        ("Yıllık faturalandırılır (#)",),
        ("destekle birlikte, #", "dönem için yıllık olarak, # üzerinden faturalandırılır"),
    ),
    "ur": Phrases(
        "ماہانہ #",
        "فی سال #",
        "# سے",
        ("سالانہ بل (#)",),
        ("سپورٹ کے ساتھ، # میں", "سالانہ بنتا ہے، # کے حساب سے"),
    ),
    "vi": Phrases(
        "# một tháng",
        "# một năm",
        "từ #",
        ("Thanh toán theo năm (#)",),
        ("kèm hỗ trợ, với giá #", "cho thời hạn một năm, với giá #"),
    ),
    "zh": Phrases(
        "每月 #",
        "每年 #",
        "# 起",
        ("按年计费\uff08#\uff09",),
        ("AI 和支持服务\uff0c#", "价格为#"),
    ),
}

# The units of the pages' measurements, by every way a language writes them.
UNITS: Final[dict[str, str]] = {
    **{f"{size}B": f"{size}B" for size in ("K", "M", "G", "T", "P", "Ki", "Mi", "Gi", "Ti", "Pi")},
    **dict.fromkeys(("GB", "Go", "\u0413\u0411"), "GB"),
    "tok/s": "tok/s",
    "ms": "ms",
    **dict.fromkeys(("s", "sn", "\u0441", "ثانية", "সেকেন্ড", "سیکنڈ"), "s"),
}
# Russian writes seconds and "with" the same: a figure before it may have either.
UNSURE: Final[str] = "\u0441"
# A unit ends where its word ends; a Chinese or an Indic word goes on without a space.
UNIT: Final[re.Pattern[str]] = re.compile(
    rf"[{SPACES}-]?({'|'.join(sorted(map(re.escape, UNITS), key=len, reverse=True))})"
    r"(?![a-zA-Z0-9\u00c0-\u024f\u0400-\u04ff\u0620-\u06d3\u1e00-\u1eff])"
)
TELUGU: Final[str] = "te"
# The two Mac requirements occur together in the platforms list and the FAQ.
MAC_REQUIREMENTS: Final[re.Pattern[str]] = re.compile(
    r"\(M2 or later with ([0-9]+) GB or more; by hand on M5 from ([0-9]+) GB;"
)
# What makes a figure the lowest one that will do, besides the sign: "27.2+" is "27.2 or later". The words stand behind
# the figure or its unit, as the pages have them. A figure with words this table lacks counts as one without, and the
# English text is shown.
PLUS: Final[str] = "+"
OR_MORE: Final[dict[str, tuple[str, ...]]] = {
    "ar": ("أو أحدث", "أو أكثر"),
    "bn": ("বা নতুন", "বা পরের", "বা বেশি"),
    "de": ("oder neuer", "oder mehr"),
    "en": ("or later", "or newer", "or more", "or higher"),
    "es": ("o posterior", "o más"),
    "fr": ("ou ultérieur", "ou plus récent", "ou plus"),
    "ha": ("ko sama", "ko sabo", "ko fiye"),
    "hi": ("या नया", "या अधिक"),
    "id": ("ke atas", "atau lebih baru", "atau lebih"),
    "ja": ("以降", "以上"),
    "mr": ("किंवा पुढील", "किंवा नवीन", "किंवा अधिक"),
    "pcm": ("abi newer", "abi one wey new pass", "abi more"),
    "pt": ("ou posterior", "ou mais"),
    "ru": ("или новее",),
    "sw": ("au mpya zaidi", "au zaidi"),
    "te": ("లేదా కొత్తది",),
    "tr": ("veya daha yeni", "veya daha fazla", "veya üzeri"),
    "ur": ("یا نیا", "یا بعد کا", "یا زیادہ"),
    "vi": ("trở lên",),
    "zh": ("或更新", "或以上"),
}
# English and Russian also say it with a word before the figure, "from 48 GB", unless a range goes on: "from 48 to 64".
FROM: Final[dict[str, tuple[str, str]]] = {"en": ("from", "to"), "ru": ("от", "до")}
WORDS, START = "or more", "from"
# The bounds of the English text and of a translation that say the same in two ways, besides the ones that are alike.
# The other languages' words for "from" are not in this table, so their figure counts as one without a bound.
SAME_BOUND: Final[frozenset[tuple[str, str]]] = frozenset(
    {(PLUS, WORDS), (WORDS, PLUS), (WORDS, START), (START, "")}
)
# A size before its figure, as Swahili has it: "GB 128". One that follows a figure is that figure's.
SIZE_FIRST: Final[re.Pattern[str]] = re.compile(
    rf"(?:^|(?<=[(])|(?<=[^\W\d][{SPACES}]))([KMGTP]i?B)[{SPACES}]$"
)
FIGURE: Final[str] = rf"\d+(?:[{MARKS}]\d+)*"
# A figure with the Latin letters of a name or a unit that stand on it: M5, 32K, Q4.
READINGS: Final[tuple[re.Pattern[str], ...]] = tuple(
    re.compile(rf"(?P<name>[A-Za-z]*)(?P<figure>{figure})(?P<letters>[A-Za-z]*)")
    for figure in (FIGURE, NUMBER)
)
# What may stand on a figure and says nothing of its value: brackets, quotation marks and the ends of clauses.
AROUND: Final[frozenset[str]] = frozenset(
    '()[]\uff08\uff09\u300c\u300d\u201c\u201d\u201e\u00ab\u00bb":;|\u00b7\uff1a\uff1b\uff0c\u3001\u3002\u060c\u061b\u0964\u06d4'
)
# Between two figures: from the one to the other.
RANGE: Final[frozenset[str]] = frozenset("\u2013\u301c")
# The ends of a clause or a sentence, when no digit follows.
STOPS: Final[frozenset[str]] = frozenset(".,?!")
# What joins a word to the figure after it (AGPL-3.0, fit.ps1), and a figure to the word after it (32K-Lesen, 32K'da).
JOINS_BEFORE: Final[frozenset[str]] = frozenset("-.")
JOINS_AFTER: Final[frozenset[str]] = frozenset("-'\u2019")
# The Unicode categories of letters and the signs on them, and of currency signs.
LETTERS: Final[frozenset[str]] = frozenset("LM")
CURRENCY_SIGN: Final[str] = "Sc"
# A dash or a stroke that stands alone before a figure, in a sentence or between two figures.
APART: Final[frozenset[str]] = frozenset({"\u2014", "/"})


# The languages that may group the digits above a thousand in pairs.
PAIRED: Final[frozenset[str]] = frozenset({"bn", "hi", "mr", "te", "ur"})
# Two bare counts of one sentence that a language says in the other order, and the words that tell them apart: Hindi has
# "in 4 slices 357 tasks". Where one of these words follows a count, it is part of what is compared.
COUNTED: Final[dict[str, dict[str, str]]] = {
    "en": {"tasks": "task", "slices": "slice"},
    "bn": {"কাজ": "task", "স্লাইসে": "slice"},
    "hi": {"कार्य": "task", "हिस्सों": "slice"},
    "mr": {"कामे": "task", "भागांत": "slice"},
    "te": {"పనులు": "task", "భాగాల్లో": "slice"},
    "tr": {"görev": "task", "dilimde": "slice"},
    "ur": {"کام": "task", "حصوں": "slice"},
}
# A product or program that a sentence gives a measurement of: a word in Latin letters with a capital or a hyphen in it.
# It stands in every translation as it is.
NAMED: Final[re.Pattern[str]] = re.compile(
    r"(?<![A-Za-z0-9_-])(?=[a-z]*[A-Z-])[A-Za-z][A-Za-z0-9]+(?:-[A-Za-z0-9]+)*(?![A-Za-z0-9])"
)
# A name that at least this share of the translations leave as it is, is the name of a product, a system or a company;
# they translate every other word.
KEPT: Final[float] = 0.75
# The languages that write no space between words.
UNSPACED: Final[frozenset[str]] = frozenset({"ja", "zh"})


@dataclass(frozen=True)
class Style:
    """How one language writes figures: the mark between thousands, and the names of the plans."""

    code: str
    mark: str
    plans: tuple[str, ...] = ()


@dataclass(frozen=True)
class Amount:
    """One price: the plan it is for (its place in ``Style.plans``), its value, currency and period.

    ``least`` is true for a price from which the plan's price starts.
    """

    plan: int | None
    value: Decimal
    currency: str
    period: str
    least: bool


class Figure(NamedTuple):
    """One figure that is no price: what it can mean, and everything that stands on it."""

    values: frozenset[Decimal | str]
    before: str
    name: str
    letters: str
    units: frozenset[str]
    after: str
    bound: str
    noun: str
    span: tuple[int, int]

    def means(self, other: Figure) -> bool:
        """Return True when a translated figure can be read as this one, with all that stands on it."""
        return (
            self.values <= other.values
            and self.units <= other.units
            and (self.before, self.name, self.letters, self.after)
            == (other.before, other.name, other.letters, other.after)
            and (self.bound == other.bound or (self.bound, other.bound) in SAME_BOUND)
            and self.noun == other.noun
        )

    def rivals(self, other: Figure) -> bool:
        """Return True when a translated figure measures the same kind of thing, so that the two may be swapped."""
        return self.units <= other.units and (self.name, self.letters, self.noun) == (
            other.name,
            other.letters,
            other.noun,
        )


def value(written: str, mark: str, paired: bool = False) -> Decimal | None:
    """Return the value of a number, or None for one that is not written the way the language writes it.

    Args:
        written: The number, in the digits of any one script.
        mark: What the language puts between thousands.
        paired: Whether it may also write 1,20,000.
    """
    digits = [c for c in written if c.isdigit()]
    if len({ord(c) - unicodedata.digit(c) for c in digits}) != 1:
        return None
    said = "".join(str(unicodedata.digit(c)) if c.isdigit() else c for c in written)
    thousands = {c for c in said if c == mark or c in ALWAYS_THOUSANDS}
    said = "".join(c if c.isdigit() else "," if c in thousands else "." for c in said)
    whole, *rest = said.split(".")
    groups = whole.split(",")
    # Thousands in groups of three, or as in India the last three and pairs before them.
    pairs = paired and len(groups[0]) <= 2 and all(len(group) == 2 for group in groups[1:-1])
    threes = len(groups[0]) <= 3 and all(len(group) == 3 for group in groups[1:-1])
    grouped = len(groups[-1]) == 3 and (threes or pairs)
    if len(rest) > 1 or "," in "".join(rest) or len(thousands) > 1:
        return None
    if (len(groups) > 1 and not grouped) or (whole.startswith("0") and whole != "0"):
        return None
    return Decimal(".".join(["".join(groups), *rest]))


@cache
def grammar(code: str) -> tuple[tuple[str, bool, re.Pattern[str]], ...]:
    """Return the patterns of a language's prices, each with its period and whether it is a lowest price."""
    said = PRICES.get(code)
    if said is None:
        return ()

    def pattern(phrase: str, whole: bool) -> str:
        first, last = phrase.split("#")
        # A sentence starts with a capital letter where the language has them.
        starts = {first, first[:1].upper() + first[1:]} if whole else {first}
        opening = "|".join(re.escape(one) for one in sorted(starts))
        return f"{'^' if whole else NO_WORD}(?:{opening}){MONEY}{re.escape(last)}"

    found = []
    for name, period in (("month", said.month), ("year", said.year)):
        for least in (False, True):
            price = said.least.replace("#", period) if least else period
            found.append((name, least, re.compile(f"{pattern(price, True)}$")))
            for phrases, whole in ((said.whole, True), (said.inside, False)):
                found.extend(
                    (name, least, re.compile(pattern(one.replace("#", price), whole) + END))
                    for one in phrases
                )
    return tuple(found)


def read(block: str, style: Style) -> tuple[list[Amount], str]:
    """Return the prices of one block in their order, without a plan's name above them, and the rest of its text."""
    found: list[tuple[tuple[int, int], Amount]] = []
    for period, least, pattern in grammar(style.code):
        for one in pattern.finditer(block):
            worth = value(one["first"] or one["last"], style.mark, style.code in PAIRED)
            if worth is None:
                continue
            ends = [0, *(end for cut in SENTENCE.finditer(block) for end in cut.span()), len(block)]
            start = max(end for end in ends if end <= one.start("money"))
            stop = min(end for end in ends if end >= one.end("money"))
            named = [n for n, name in enumerate(style.plans) if name in block[start:stop]]
            currency = CURRENCIES[one["after"] or one["before"]]
            plan = named[0] if len(named) == 1 else None
            found.append((one.span("money"), Amount(plan, worth, currency, period, least)))
    found.sort(key=lambda each: each[0])
    rest, at = "", 0
    for (start, stop), _ in found:
        rest += block[at:start] + "\n"
        at = max(at, stop)
    return [amount for _, amount in found], rest + block[at:]


def amounts(blocks: list[str], style: Style) -> list[list[Amount]]:
    """Return the prices of each block. A block that is a plan's name says whose the prices under it are."""
    found: list[list[Amount]] = []
    under: int | None = None
    for block in blocks:
        if block in style.plans:
            under = style.plans.index(block)
        prices, _ = read(block, style)
        found.append([replace(one, plan=under) if one.plan is None else one for one in prices])
    return found


def in_word(c: str) -> bool:
    """Return True for a letter of any script, and for the signs that are written on letters."""
    return bool(c) and unicodedata.category(c)[0] in LETTERS


def alone(word: str) -> str:
    """Return a sign that stands beside a figure with a space between them; nothing for a word or a clause's end."""
    plain = not word or word in APART or any(c in AROUND | STOPS for c in (word[0], word[-1]))
    return "" if plain or any(c.isalnum() or in_word(c) for c in word) else word


def before(text: str) -> str:
    """Return what stands on a figure, or alone before it, and may change it; nothing for what may not."""
    last, second = text[-1:], text[-2:-1]
    if last.isspace():
        return alone(text.split()[-1] if text.strip() else "")
    if not last or last in AROUND or in_word(last):
        return ""
    joined = (last in JOINS_BEFORE and in_word(second)) or (last in RANGE and second.isdigit())
    return "" if joined else last


def after(text: str) -> str:
    """Return what stands behind a figure or its unit and may change it; nothing for what may not."""
    first, second = text[:1], text[1:2]
    if first.isspace():
        return alone(text.split()[0] if text.strip() else "")
    if not first or first in AROUND or in_word(first):
        return ""
    joined = (
        (first in JOINS_AFTER and in_word(second))
        or (first in STOPS and not second.isdigit())
        or (first in RANGE and second.isdigit())
        # German: "1.6- bis 2.0-mal".
        or text.startswith("- bis ")
    )
    return "" if joined else first


def bound(head: str, tail: str, code: str) -> str:
    """Return how a text says that a figure is the lowest one: by its sign, by words, or not at all."""
    if tail.startswith(PLUS):
        return PLUS
    said = tail.lstrip(SPACES)
    for words in OR_MORE.get(code, ()):
        if said.startswith(words) and (code in UNSPACED or not in_word(said[len(words) :][:1])):
            return WORDS
    first, to = FROM.get(code, ("", ""))
    last = head.split()[-1:]
    if first and last and last[0].strip("(").lower() == first and not said.startswith(f"{to} "):
        return START
    return ""


def counted(tail: str, code: str) -> str:
    """Return what a bare count counts, or nothing when its word is not one of those that tell two counts apart."""
    word = re.match(rf"(?:টি)?[{SPACES}]([^\s\d.,;:()]+)", tail)
    return COUNTED.get(code, {}).get(word[1], "") if word else ""


def owners(text: str, one: Figure, two: Figure) -> tuple[str, str] | None:
    """Return the two different names that stand nearest to two figures, one each, or None without two names."""
    names = [
        (name[0], name.start(), name.end()) for name in NAMED.finditer(text) if name[0] not in UNITS
    ]

    def away(name: tuple[str, int, int], figure: Figure) -> int:
        return max(name[1] - figure.span[1], figure.span[0] - name[2], 0)

    pairs = [(a, b) for a in names for b in names if a[0] != b[0]]
    if not pairs:
        return None
    first, second = min(pairs, key=lambda pair: away(pair[0], one) + away(pair[1], two))
    return first[0], second[0]


def exchanged(text: str, other: str, matched: list[tuple[Figure, Figure]]) -> bool:
    """Return True when two measurements of one kind stand with each other's names in the translated text."""
    for place, (one, its) in enumerate(matched):
        for two, theirs in matched[place + 1 :]:
            if not one.rivals(two) or one.values == two.values:
                continue
            names = owners(text, one, two)
            if names and owners(other, its, theirs) == names[::-1]:
                return True
    return False


def named(text: str) -> frozenset[str]:
    """Return the names in a text, and whatever else is written like one."""
    return frozenset(name[0] for name in NAMED.finditer(text)) - UNITS.keys()


def times(name: str, text: str) -> int:
    """Return how often a name stands in a text, also as a part of a compound: German "Apple-Silicon-Mac"."""
    return len(re.findall(rf"(?<![A-Za-z0-9]){re.escape(name)}s?(?![A-Za-z0-9])", text))


def measured(text: str, style: Style) -> list[tuple[int, int]]:
    """Return where the figures with a unit stand in a text."""
    return [one.span for one in figures(text, style, READINGS[0]) if one.units != {""}]


def products(blocks: list[tuple[list[str], list[list[str]]]], style: Style) -> frozenset[str]:
    """Return the names of the products that the site's figures are about, as the English pages name them.

    They stand in the first cell of a table row with a measurement, among other words; a product's name is one that
    the translations leave as it is. What labels a benchmark bar is a name in any case.

    Args:
        blocks: The lines of each English block, and those of its translations.
        style: How English writes figures.
    """
    kept: Counter[str] = Counter()
    every: Counter[str] = Counter()
    heads: set[str] = set()
    labels: set[str] = set()
    for lines, others in blocks:
        text = "\n".join(lines)
        for name in named(text):
            stands = times(name, text)
            every[name] += len(others)
            kept[name] += sum(times(name, "\n".join(other)) == stands for other in others)
        found = [(line, measured(line, style)) for line in lines] if len(lines) > 1 else []
        if any(spans for _, spans in found):
            heads |= named(lines[0])
        for line, spans in found[1:]:
            if spans and spans[-1][1] == len(line):
                labels |= named(line)
    return labels | {name for name in heads if kept[name] >= KEPT * every[name]}


def same_products(
    lines: list[str], style: Style, others: list[str], other_style: Style, names: frozenset[str]
) -> bool:
    """Return True when each line of a translated block names the products of the English line.

    A bar of a table and a cell are lines of their own, so a figure keeps the product of its bar and of its row.
    Within a line, each matched measurement keeps its product even when a language writes the name
    on the other side of the figure.

    Args:
        lines: The lines of the English block.
        style: How English writes figures.
        others: The lines of the translated one.
        other_style: How the translation writes figures.
        names: The names of products.
    """
    if not any(c.isdigit() for line in lines for c in read(line, style)[1]):
        return True
    if len(lines) != len(others):
        return False
    longest = sorted(names, key=lambda name: (-len(name), name))
    said = re.compile(rf"(?<![A-Za-z0-9])({'|'.join(map(re.escape, longest))})s?(?![A-Za-z0-9])")
    for line, other in zip(lines, others, strict=True):
        theirs = [name[1] for name in said.finditer(other)] if names else []
        ours = [(name[1], name.start()) for name in said.finditer(line)] if names else []
        if len(ours) != len(theirs):
            return False
        at = 0
        spans = measured(line, style)
        for end in [*(start for start, _ in spans), len(line)]:
            group = [name for name, start in ours[at:] if start < end]
            if sorted(group) != sorted(theirs[at : at + len(group)]):
                return False
            at += len(group)
        if (
            ours
            and len(spans) > 1
            and not same_figures(
                read(line, style)[1],
                style,
                read(other, other_style)[1],
                other_style,
                product_names=said,
            )
        ):
            return False
    return True


def measurement_products(
    text: str, measurements: list[Figure], names: re.Pattern[str], *, adjacent: bool = False
) -> Counter[tuple[int, str]]:
    """Return the unambiguous name and measurement pairs in a line.

    The English text establishes the link when the name directly labels a figure. Other
    mentions may be headings, descriptive prose, or names shared by several figures.
    """
    spans = sorted((figure.span, index) for index, figure in enumerate(measurements))
    products: Counter[tuple[int, str]] = Counter()
    for name in names.finditer(text):
        before = [
            (text[end : name.start()], index) for (_, end), index in spans if end <= name.start()
        ]
        after = [
            (text[name.end() : start], index) for (start, _), index in spans if name.end() <= start
        ]
        nearby = [
            (gap, index)
            for gap, index in before[-1:] + after[:1]
            if not SENTENCE.search(gap)
            and not any(mark in gap for mark in ",\uff0c\u3001\u061b\u060c|")
        ]
        if adjacent or len(nearby) > 1:
            # A name between two measurements needs to sit next to exactly one.
            nearby = [
                (gap, index) for gap, index in nearby if not gap.strip(" \t\u00a0\u202f:\uff1a")
            ]
        if len(nearby) == 1:
            products[(nearby[0][1], name[1])] += 1
    return products


def same_measurement_products(
    text: str, other: str, matched: list[tuple[Figure, Figure]], names: re.Pattern[str]
) -> bool:
    """Compare products by matched measurement, including measurements with no named product."""
    measurements = [(one, its) for one, its in matched if one.units != {""}]
    if len(measurements) <= 1:
        return True
    ours = measurement_products(text, [one for one, _ in measurements], names, adjacent=True)
    theirs = measurement_products(other, [its for _, its in measurements], names)
    return not (ours - theirs)


def figures(
    text: str, style: Style, pattern: re.Pattern[str], *, nouns: bool = True
) -> list[Figure]:
    """Return the figures of a text that are no prices, each with its sign, its unit and what else stands on it."""
    # The pages keep the English full stop of a measurement in every language.
    marks = (style.mark, ENGLISH_MARK)
    found = []
    for one in pattern.finditer(text):
        name, written, letters = one["name"], one["figure"], one["letters"]
        worths = [value(written, mark, style.code in PAIRED) for mark in marks]
        values = {worth for worth in worths if worth is not None} or {written}
        unit = UNIT.match(text, one.end("figure"))
        start, end = one.start(), unit.end() if unit else one.end()
        letters = "" if unit else letters
        if not unit and not name and (unit := SIZE_FIRST.search(text[:start])):
            start = unit.start()
        limit = bound(text[:start], text[end:], style.code)
        found.append(
            Figure(
                values=frozenset(values),
                before=before(text[:start]),
                name=name,
                letters=letters,
                units=frozenset(
                    {UNITS[unit[1]], *([""] if unit[1] == UNSURE else [])} if unit else {""}
                ),
                after=after(text[end:].removeprefix(PLUS)),
                bound=limit,
                noun=counted(text[end:], style.code) if nouns and not unit else "",
                span=(start, end),
            )
        )
    return found


def same_figures(
    text: str,
    style: Style,
    other: str,
    other_style: Style,
    *,
    product_names: re.Pattern[str] | None = None,
) -> bool:
    """Return True when a translated text states the figures of the English one, in any order.

    Args:
        text: The English text, without its prices.
        style: How English writes figures.
        other: The translated one.
        other_style: How its language writes figures.
        product_names: The products to bind to the matched measurements, when checking one line.
    """
    if other_style.code == TELUGU and (mac := MAC_REQUIREMENTS.search(text)):
        # Match both complete clauses, including which minimum belongs to which Mac, and compare the rest.
        telugu = f"(M2 లేదా కొత్తది, {mac[1]} GB+; M5: {mac[2]} GB+ చేత్తో;"
        if telugu in other:
            text, other = text.replace(mac[0], "(", 1), other.replace(telugu, "(", 1)
    nouns = other_style.code in COUNTED
    english = figures(text, style, READINGS[0], nouns=nouns)
    # A space between two groups of digits may stand between thousands, or between two figures.
    for pattern in READINGS:
        left = figures(other, other_style, pattern)
        matched = []
        for figure in english:
            # Two of one kind stand in the same order in every language: in another one, they may be swapped.
            match = next((one for one in left if figure.rivals(one)), None)
            if match is None or not figure.means(match):
                break
            left.remove(match)
            matched.append((figure, match))
        else:
            if not (left or exchanged(text, other, matched)) and (
                product_names is None
                or same_measurement_products(text, other, matched, product_names)
            ):
                return True
    return False


def priced(text: str) -> bool:
    """Return True when a currency stands in a text."""
    return any(sign in text for sign in CURRENCIES) or any(
        unicodedata.category(c) == CURRENCY_SIGN for c in text
    )


def agree(english: list[str], style: Style, other: list[str], other_style: Style) -> bool:
    """Return True when a translation states the prices and figures of the English text, block by block.

    A currency that is left when the prices are read belongs to one that could not be read whole.

    Args:
        english: The English blocks.
        style: How English writes figures.
        other: The translated blocks, as many.
        other_style: How their language writes figures.
    """
    if amounts(english, style) != amounts(other, other_style):
        return False
    for one, two in zip(english, other, strict=True):
        rest, other_rest = read(one, style)[1], read(two, other_style)[1]
        if priced(rest) or priced(other_rest):
            return False
        if not same_figures(rest, style, other_rest, other_style):
            return False
    return True
