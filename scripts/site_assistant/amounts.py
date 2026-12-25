"""Find the amounts in an answer that the site's own text does not state (docs/dev/site-assistant.md)."""

from __future__ import annotations

import re
from typing import Final

_ONES: Final[dict[str, int]] = {
    word: number
    for number, word in enumerate(
        "one two three four five six seven eight nine ten "
        "eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen".split(),
        1,
    )
}
_TENS: Final[dict[str, int]] = dict(
    (
        ("twenty", 20),
        ("thirty", 30),
        ("forty", 40),
        ("fifty", 50),
        ("sixty", 60),
        ("seventy", 70),
        ("eighty", 80),
        ("ninety", 90),
    )
)
WORDS: Final[dict[str, str]] = {
    **{word: str(number) for word, number in _ONES.items()},
    **{word: str(number) for word, number in _TENS.items()},
}
COMPOUND_WORD: Final[re.Pattern[str]] = re.compile(
    rf"\b({'|'.join(_TENS)})[\s-]+({'|'.join(list(_ONES)[:9])})\b", re.IGNORECASE
)
WORD: Final[re.Pattern[str]] = re.compile(rf"\b({'|'.join(WORDS)})\b", re.IGNORECASE)
# A space, comma or dot before exactly three digits groups thousands; it is not a decimal mark.
GROUP: Final[re.Pattern[str]] = re.compile(r"(?<=\d)[,.\u00a0\u202f ](?=\d{3}(?!\d))")
NUMBER: Final[str] = r"(\d+(?:[.,]\d+)?)"
CURRENCY_WORD: Final[str] = (
    r"\b(?:USD|EUR|GBP|CHF|JPY|CNY|RMB|CAD|AUD|INR|BRL|KRW|"
    r"dollars?|euros?|pounds?|francs?|franken|yen|yuan|pesos?|reais|rupees?|d[oó]lares?)\b"
)
CURRENCY_SIGN: Final[str] = r"(?:US\$|\$|€|£|¥|₩|₹|ドル|円|ユーロ|フラン)"
CURRENCY: Final[str] = rf"(?:{CURRENCY_WORD}|{CURRENCY_SIGN})"
MONEY: Final[re.Pattern[str]] = re.compile(
    rf"{CURRENCY}\s*{NUMBER}|{NUMBER}\s*{CURRENCY}", re.IGNORECASE
)
UNIT: Final[re.Pattern[str]] = re.compile(
    rf"{NUMBER}[\s-]*(?:(?:working|business|calendar)[\s-]+)?(node|hour|day|week|month|year)s?\b",
    re.IGNORECASE,
)
ANY: Final[re.Pattern[str]] = re.compile(NUMBER)
# The visitor's own machines: an answer may count them as nodes (client laptops and phones excluded).
MACHINES: Final[re.Pattern[str]] = re.compile(
    rf"{NUMBER}\s*(?:servers?|machines?|box(?:es)?|computers?|sparks?|nodes?|macs?|pcs?|"
    r"workstations?|hosts?|systems?|instances?)\b",
    re.IGNORECASE,
)
# The administrator's command and its first two words; a shortened or made-up one is run as it is read.
COMMAND: Final[re.Pattern[str]] = re.compile(r"\bragon-admin +[a-z][a-z-]* +[a-z][a-z-]*")
# Below this a bare number is a count of anything; from it on it has to be the site's.
LARGE: Final[float] = 100


def commands(text: str) -> set[str]:
    """Return the ``ragon-admin`` commands a text names, each by its first two words."""
    return set(COMMAND.findall(text))


def _plain(text: str) -> str:
    without_compounds = COMPOUND_WORD.sub(
        lambda found: str(_TENS[found.group(1).lower()] + _ONES[found.group(2).lower()]),
        text,
    )
    without_words = WORD.sub(lambda found: WORDS[found.group(1).lower()], without_compounds)
    return GROUP.sub("", without_words)


def _value(number: str) -> float:
    return float(number.replace(",", "."))


def _money(text: str) -> set[float]:
    return {_value(a or b) for a, b in MONEY.findall(text)}


def _units(text: str) -> set[tuple[float, str]]:
    return {(_value(number), unit.lower()) for number, unit in UNIT.findall(text)}


def invented(answer: str, known: str, question: str = "") -> list[str]:
    """Return the amounts of an answer that the known text does not state.

    Money must be money in the known text; a node count or a duration must stand there with its unit; any
    other number from 100 on must be there. What the visitor wrote may be said back, never as money.

    Args:
        answer: What the model wrote.
        known: The facts and passages the model was given.
        question: The visitor's question.

    Returns:
        One description per unstated amount, empty when all are stated.
    """
    answer, known, question = _plain(answer), _plain(known), _plain(question)
    found = [f"{value:g} money" for value in _money(answer) - _money(known)]
    theirs = {(_value(number), "node") for number in MACHINES.findall(question)}
    found += [
        f"{value:g} {unit}"
        for value, unit in _units(answer) - _units(known) - _units(question) - theirs
    ]
    said = {_value(number) for number in ANY.findall(known + " " + question)}
    found += [
        f"{value:g}"
        for value in {_value(number) for number in ANY.findall(answer)} - said
        if value >= LARGE
    ]
    return sorted(found)
