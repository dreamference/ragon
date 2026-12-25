"""Refuse a finished answer that says nothing is sent without its exceptions (docs/dev/site-assistant.md).

The check reads English; an answer in another language is translated for it first.
"""

from __future__ import annotations

import re
from typing import Final

# Claims about everything at once. A claim about one thing only ("your mail is not stored") passes.
NOTHING: Final[re.Pattern[str]] = re.compile(
    r"\bsends? (?:absolutely )?nothing\b"
    r"|\bnothing (?:at all )?(?:is (?:ever )?)?(?:sent|sends|leaves|goes out)\b"
    r"|\b(?:(?:does|do|will|would)(?: not|n't)|never) sends? (?:anything|any data|any information)\b"
    r"|\bno (?:data|information) (?:is (?:ever )?)?(?:sent|leaves)\b"
    r"|\bsends? no (?:data|information)\b"
    r"|\b(?:everything|all (?:of )?(?:your )?data) (?:stays|remains)\b"
    r"|\bnever (?:sent |goes |reaches )?(?:to )?(?:a |any )?cloud\b",
    re.IGNORECASE,
)
# What such a claim has to name in the same answer: each group once.
EXCEPTIONS: Final[tuple[re.Pattern[str], ...]] = tuple(
    re.compile(words, re.IGNORECASE)
    for words in (
        r"search|fetch",
        r"download|updat",
        r"mail|messenger|chat|telegram|discord|signal|matrix|drive|calendar",
    )
)
AUDIT: Final[re.Pattern[str]] = re.compile(r"\baudit egress\b|\begress audit\b", re.IGNORECASE)
# The platforms that have the egress audit; an answer that names it names them.
AUDITED: Final[tuple[str, ...]] = ("linux", "windows")


# A bare yes or no in front of an answer that itself says the matter is not settled.
OPENER: Final[re.Pattern[str]] = re.compile(r"\s*(?:Yes|No)\.\s+")
OPEN: Final[re.Pattern[str]] = re.compile(
    r"\bmay (?:differ|change)\b|\bpages? (?:do|does) not (?:state|say|describe|specify)\b", re.IGNORECASE
)


def without_slogan(pages: str) -> str:
    """Return the pages without the lines that claim nothing is sent, which a model copies bare."""
    return "\n".join(line for line in pages.split("\n") if not NOTHING.search(line))


def unsupported(answer: str) -> bool:
    """Return True when the answer claims more than the privacy pages do.

    Args:
        answer: The finished answer, in English.

    Returns:
        True for a claim that nothing is sent without its exceptions, and for the egress audit named
        without the platforms that have it.
    """
    if NOTHING.search(answer) and not all(group.search(answer) for group in EXCEPTIONS):
        return True
    return bool(AUDIT.search(answer)) and not all(name in answer.lower() for name in AUDITED)
