"""Refuse a finished answer that says nothing is sent without its exceptions (docs/dev/site-assistant.md).

The check reads English; an answer in another language is translated for it first.
"""

from __future__ import annotations

import re
from typing import Final

# Claims about everything at once. A claim about one thing only ("your mail is not stored") passes.
NOTHING: Final[re.Pattern[str]] = re.compile(
    r"\bsends? (?:absolutely )?nothing\b"
    r"|\bnothing (?:at all |ever )?(?:(?:is|gets) (?:ever )?)?(?:sent|sends|leaves|goes out|shared)\b"
    r"|\b(?:no|none of (?:your|the|my)) (?:data|information|code|prompts?|files?) (?:ever )?"
    r"(?:(?:is|are|gets) (?:ever )?)?(?:sent|leaves?|shared)\b"
    r"|\b(?:your|the) (?:data|code|prompts?|files?) never (?:leaves?|goes)\b"
    r"|\byour (?:data|code|prompts?|files?) (?:all )?(?:stays?|remains?) (?:with you|on your|local\b|private\b)"
    r"|\bwe never (?:see|receive|get|collect)\b"
    r"|\bno other (?:data|information) (?:is )?(?:ever )?sent\b"
    r"|\b(?:(?:does|do)(?: not|n't)|never) sends? (?:your )?(?:repositories|code|prompts|chats|files|data)\b"
    r"[^.]*?\b(?:anywhere\b(?! else)|outside your (?:network|machine)\b)"
    r"|\bturns? all (?:of )?(?:this|that|it|these) off\b"
    r"|\ball (?:of )?(?:this|that|it|these) (?:is|are) (?:switched |turned )?(?:off|blocked)\b"
    r"|\b(?:(?:does|do|will|would)(?: not|n't)|never) sends? (?:anything|any data|any information)\b"
    r"|\bno (?:data|information) (?:is (?:ever )?)?(?:sent|leaves)\b"
    r"|\bsends? no (?:data|information)\b"
    r"|\b(?:everything|all (?:of )?(?:your )?data) (?:stays|remains)\b"
    r"|\bnever (?:sent |goes |reaches )?(?:to )?(?:a |any )?cloud\b",
    re.IGNORECASE,
)
# A claim that shuts out its own exceptions.
ABSOLUTE: Final[re.Pattern[str]] = re.compile(
    r"\bor (?:to )?(?:anyone|anybody|anywhere)\b|\bnot even\b|\bitself sends nothing\b"
    r"|\ball (?:of )?(?:this|that|it|these) (?:is|are) (?:switched |turned )?(?:off|blocked)\b"
    r"|\bturns? all (?:of )?(?:this|that|it|these) off\b"
    r"|\bno other (?:data|information)\b|\bprompts\b[^.]*\b(?:anywhere|outside your (?:network|machine))\b",
    re.IGNORECASE,
)
# What turns such a claim into the statement of an exception.
QUALIFIED: Final[re.Pattern[str]] = re.compile(
    r"\b(?:except|apart from|other than|besides|unless|but|only)\b", re.IGNORECASE
)
SENTENCES: Final[re.Pattern[str]] = re.compile(r"(?<=[.!?])\s+|\n")
# Words only English prose is full of: fewer of them than this share and the text is not read as English.
ENGLISH_WORDS: Final[frozenset[str]] = frozenset(
    "the is are to of and your you it on not with for that from this can does has have at by when "
    "only as or be".split()
)
ENGLISH_SHARE: Final[float] = 0.2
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


def english(text: str) -> bool:
    """Return True when the text reads as English; a model may answer in another language than asked."""
    words = re.findall(r"[^\W\d_]+", text.lower())
    return bool(words) and sum(word in ENGLISH_WORDS for word in words) >= ENGLISH_SHARE * len(words)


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
    # With the exceptions after it the claim is still the first thing read, so it may not open the answer.
    sentences = SENTENCES.split(OPENER.sub("", answer.strip(), count=1))
    for number, sentence in enumerate(sentences):
        if not NOTHING.search(sentence) or QUALIFIED.search(sentence):
            continue
        if number == 0 or ABSOLUTE.search(sentence):
            return True
    return bool(AUDIT.search(answer)) and not all(name in answer.lower() for name in AUDITED)
