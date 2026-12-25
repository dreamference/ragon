"""Find the amounts in an answer that the site's own text does not state (docs/dev/site-assistant.md)."""

from __future__ import annotations

import re
from typing import Final

WORDS: Final[dict[str, str]] = {
    word: str(number)
    for number, word in enumerate("one two three four five six seven eight nine ten".split(), 1)
}
WORD: Final[re.Pattern[str]] = re.compile(rf"\b({'|'.join(WORDS)})\b", re.IGNORECASE)
# A space, comma or dot before exactly three digits groups thousands; it is not a decimal mark.
GROUP: Final[re.Pattern[str]] = re.compile(r"(?<=\d)[,.\u00a0\u202f ](?=\d{3}(?!\d))")
NUMBER: Final[str] = r"(\d+(?:[.,]\d+)?)"
CURRENCY: Final[str] = r"(?:USD|EUR|US\$|\$|€|dollars?\b|euros?\b)"
MONEY: Final[re.Pattern[str]] = re.compile(
    rf"{CURRENCY}\s*{NUMBER}|{NUMBER}\s*{CURRENCY}", re.IGNORECASE
)
UNIT: Final[re.Pattern[str]] = re.compile(
    rf"{NUMBER}[\s-]*(?:(?:working|business|calendar)[\s-]+)?(node|hour|day|week|month|year)s?\b",
    re.IGNORECASE,
)
ANY: Final[re.Pattern[str]] = re.compile(NUMBER)
# The visitor's own machines: an answer may count them as nodes.
MACHINES: Final[re.Pattern[str]] = re.compile(
    rf"{NUMBER}\s*(?:servers?|machines?|box(?:es)?|computers?|sparks?|nodes?)\b", re.IGNORECASE
)
# The administrator's command and its first two words; a shortened or made-up one is run as it is read.
COMMAND: Final[re.Pattern[str]] = re.compile(r"\bragon-admin +[a-z][a-z-]* +[a-z][a-z-]*")
# Below this a bare number is a count of anything; from it on it has to be the site's.
LARGE: Final[float] = 100


def _plain(text: str) -> str:
    return GROUP.sub("", WORD.sub(lambda found: WORDS[found.group(1).lower()], text))


def _value(number: str) -> float:
    return float(number.replace(",", "."))


def _money(text: str) -> set[float]:
    return {_value(a or b) for a, b in MONEY.findall(text)}


def _units(text: str) -> set[tuple[float, str]]:
    return {(_value(number), unit.lower()) for number, unit in UNIT.findall(text)}


def invented(answer: str, known: str, question: str = "") -> list[str]:
    """Return the amounts and commands of an answer that the known text does not state.

    Money must be money in the known text; a node count or a duration must stand there with its unit; any
    other number from 100 on must be there. An
    ``ragon-admin`` command's first two words must be a command the text names. What the visitor wrote may be said back, never as money.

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
    commands = set(COMMAND.findall(known))
    found += [f"{command} command" for command in set(COMMAND.findall(answer)) - commands]
    said = {_value(number) for number in ANY.findall(known + " " + question)}
    found += [
        f"{value:g}"
        for value in {_value(number) for number in ANY.findall(answer)} - said
        if value >= LARGE
    ]
    return sorted(found)
