"""Refuse a finished answer that claims more than the privacy pages do (docs/dev/site-assistant.md).

The check reads English; an answer in another language is translated for it first.
"""

from __future__ import annotations

import re
from typing import Final

# Blanket claims that nothing at all leaves the machine or goes out to the network.
BLANKET: Final[re.Pattern[str]] = re.compile(
    r"(?<!signal )\bsends? (?:absolutely )?nothing\b"
    r"|\bnothing (?:at all |ever )?(?:(?:is|gets) (?:ever )?)?(?:sent|sends|leaves|goes out|shared|transmitted)\b"
    r"|\bno other (?:data|information) (?:is )?(?:ever )?sent\b"
    r"|\bturns? all (?:of )?(?:this|that|it|these) off\b"
    r"|\ball (?:of )?(?:this|that|it|these) (?:is|are) (?:switched |turned )?(?:off|blocked)\b"
    r"|\b(?:(?:does|do|will|would)(?: not|n't)|never) (?:ever )?(?:sends?|transmits?) "
    r"(?:anything|any data|any information)\b"
    r"|\bno (?:data|information) (?:at all |ever )?(?:(?:is|gets) (?:ever )?)?"
    r"(?:sent|leaves|transmitted|goes out|shared)\b"
    r"|\bsends? no (?:data|information)\b"
    r"|\b(?:everything|every byte|all (?:of )?(?:(?:your|the|our) )?(?:data|traffic|bytes?|it|them)) "
    r"(?:stays?|remains?)\b"
    r"|\bnever (?:sent |goes |reaches )?(?:to )?(?:a |any )?cloud\b",
    re.IGNORECASE,
)

# Claims about user content (code, prompts, chats, files, queries). Repositories alone never go out.
_CONTENT_NOUN: Final[str] = (
    r"(?:source )?(?:data|information|code|texts?|prompts?|inputs?|queries|chats?|conversations?|files?)"
)
_CONTENT_LIST: Final[str] = (
    rf"(?:repositories,?\s*(?:,|and|or)\s*)*{_CONTENT_NOUN}"
    rf"(?:\s*(?:,|and|or)\s*(?:(?:your|the|our|my|entered)\s+)?(?:{_CONTENT_NOUN}|repositories))*"
)
CONTENT_CLAIM: Final[re.Pattern[str]] = re.compile(
    rf"\b(?:no|none of (?:your|the|my|our)) {_CONTENT_LIST} (?:ever )?"
    r"(?:(?:is|are|gets?) (?:ever )?)?(?:sent|leaves?|go(?:es)?\b|shared|transmitted)\b"
    rf"|(?<!telemetry )(?<!usage )(?<!analytics )\b(?:(?:your|the|our|my|entered)\s+)?{_CONTENT_LIST}\s+"
    r"(?:never (?:leaves?|go(?:es)?\b|reaches?\b)|(?:is|are) never (?:sent|transmitted|shared)"
    r"|(?:all )?(?:stays?|remains?) (?:with you|on your|in(?:side)? (?:your|the|our)|local\b|private\b|within\b))"
    r"|\b(?:we|dreamference|ragon) never (?:sees?|receives?|gets?|"
    r"collects?(?! (?:any )?(?:telemetry|analytics|usage|crash)))\b"
    rf"|\b(?:(?:does|do)(?: not|n't)|never) sends? (?:your |our |the )?{_CONTENT_LIST}\b"
    r"[^.?!]*?\b(?:anywhere\b(?! else)|outside (?:your|the|our) (?:network|machine|company|office|building)\b)",
    re.IGNORECASE,
)
NOTHING: Final[re.Pattern[str]] = re.compile(
    f"{BLANKET.pattern}|{CONTENT_CLAIM.pattern}", re.IGNORECASE
)

# A two-sentence question-and-denial split ("Does any prompt or file leave our office? Not a single byte.").
SPLIT_QUESTION: Final[re.Pattern[str]] = re.compile(
    r"\b(?:does|do|is|are|can|could|will|would)\b[^?]*\b"
    r"(?:leaves?|go(?:es)? (?:out|outside)|sent|transmitted)\b[^?]*\?\s*\Z",
    re.IGNORECASE,
)
SPLIT_DENIAL: Final[re.Pattern[str]] = re.compile(
    r"\A\s*(?:no\b|never\b|not at all\b|by no means\b|not a (?:single )?(?:byte|bit|word|thing)\b|"
    r"none(?: at all)?\b|nothing\b)",
    re.IGNORECASE,
)

# Claims that shut out their own exceptions or over-promise beyond any public page; never excused by qualifiers.
ABSOLUTE: Final[re.Pattern[str]] = re.compile(
    r"\bor (?:to )?(?:anyone|anybody|anywhere)\b"
    r"|\bnot even\b(?! a read receipt)"
    r"|\bitself sends nothing\b"
    r"|\ball (?:of )?(?:this|that|it|these) (?:is|are) (?:switched |turned )?(?:off|blocked)\b"
    r"|\bturns? all (?:of )?(?:this|that|it|these) off\b"
    r"|\bno other (?:data|information)\b"
    r"|\bno(?:body| one) else (?:ever )?(?:sees?|reads?|gets?|receives?|can see|can read) "
    r"(?:your |the )?(?:e?mail|messages?|code|prompts?|files?|chats?|data)\b"
    r"|\bproof that ragon opens no outside connection\b",
    re.IGNORECASE,
)

# Air-gap over-claims: user-configured MCP servers are NOT blocked by /airgapped on (#3344).
FALSE_AIRGAP_MCP: Final[re.Pattern[str]] = re.compile(
    r"\bmcp servers?\b[^.?!]*\b(?:cannot|can't|can not|do(?:es)? not|don't|doesn't|unable to|"
    r"blocked from|prevented from|cut off from)\s+(?:still\s+)?(?:reach|access|connect|use|go out|talk)\b"
    r"|\bmcp servers?\b[^.?!]*\b(?:thus|therefore|so)\s+(?:they\s+)?(?:cannot|can't|do not|unable to)\b"
    r"|(?<!not )(?<!never )\b(?:blocks?|stops?|prevents?|cuts? off|disables?)\b[^.?!]{0,40}\bmcp servers?\b",
    re.IGNORECASE,
)
ONLY_MODEL_SERVER: Final[re.Pattern[str]] = re.compile(
    r"\bonly the model server is reached\b", re.IGNORECASE
)
AIRGAP_EXCLUSIONS: Final[re.Pattern[str]] = re.compile(
    r"\bmcp\b|\bdoes not cover\b|\boutside the sandbox\b", re.IGNORECASE
)

# Explicit exception markers ("but" and "only" do NOT excuse a blanket opening claim, #3349).
QUALIFIED: Final[re.Pattern[str]] = re.compile(
    r"\b(?:except|apart from|other than|besides|unless)\b", re.IGNORECASE
)
# Content claims from privacy.md:26 may qualify in the same sentence ("by default") or the next ("The only content...").
CONTENT_SAME_QUALIFIED: Final[re.Pattern[str]] = re.compile(
    r"\b(?:except|apart from|other than|besides|unless|by default)\b", re.IGNORECASE
)
CONTENT_NEXT_QUALIFIED: Final[re.Pattern[str]] = re.compile(
    r"\b(?:the )?only (?:content|data|things?|traffic|requests?) (?:that |which )?"
    r"(?:leaves?|is sent|are sent|goes? out)\b|\bnetwork traffic occurs only\b",
    re.IGNORECASE,
)
SENTENCES: Final[re.Pattern[str]] = re.compile(r"(?<=[.!?])\s+|\n")

# Words only English prose is full of: fewer of them than this share and the text is not read as English.
ENGLISH_WORDS: Final[frozenset[str]] = frozenset(
    "the is are was were to of and your you it its on not with for that from this these those "
    "can could does do did has have had at by when where which who why how what only as or be been "
    "will would may must should if so then than there their they them we our us my i an all any "
    "ever never into out up off over under after before within without through between about "
    "each every both more most other such use uses used run runs start starts".split()
)
ENGLISH_SHARE: Final[float] = 0.2

# Blanket claims must name all three groups; content claims must name the two content-sending groups (#3346).
EXCEPTIONS: Final[tuple[re.Pattern[str], ...]] = tuple(
    re.compile(words, re.IGNORECASE)
    for words in (
        r"search|fetch",
        r"download|updat",
        r"mail|messenger|chat|telegram|discord|signal|matrix|kakao|wechat|drive|calendar",
    )
)
CONTENT_EXCEPTIONS: Final[tuple[re.Pattern[str], ...]] = tuple(
    re.compile(words, re.IGNORECASE)
    for words in (
        r"search|fetch|url",
        r"mail|messenger|chat|telegram|discord|signal|matrix|kakao|wechat|drive|calendar",
    )
)

AUDIT: Final[re.Pattern[str]] = re.compile(r"\baudit egress\b|\begress audit\b", re.IGNORECASE)
# The platforms that have the egress audit; an answer that names it names them.
AUDITED: Final[tuple[str, ...]] = ("linux", "windows")

# A bare yes or no in front of an answer that itself says the matter is not settled.
OPENER: Final[re.Pattern[str]] = re.compile(r"\s*(?:Yes|No)\.\s+")
OPEN: Final[re.Pattern[str]] = re.compile(
    r"\bmay (?:differ|change)\b|\bpages? (?:do|does) not (?:state|say|describe|specify)\b",
    re.IGNORECASE,
)


PROSE_NOISE: Final[re.Pattern[str]] = re.compile(r"https?://\S+|`[^`]*`")


def english(text: str) -> bool:
    """Return True when the text reads as English; a model may answer in another language than asked."""
    words = re.findall(r"[^\W\d_]+", PROSE_NOISE.sub(" ", text).lower())
    return bool(words) and sum(word in ENGLISH_WORDS for word in words) >= ENGLISH_SHARE * len(
        words
    )


def without_slogan(pages: str) -> str:
    """Return the pages without the lines that claim nothing is sent, which a model copies bare."""
    return "\n".join(
        line for line in pages.split("\n") if not (BLANKET.search(line) or ABSOLUTE.search(line))
    )


def _split_denial_without_exceptions(answer: str) -> bool:
    raw = [s for s in SENTENCES.split(answer.strip()) if s.strip()]
    has_all = all(group.search(answer) for group in EXCEPTIONS)
    return any(
        SPLIT_QUESTION.search(raw[idx])
        and SPLIT_DENIAL.search(raw[idx + 1])
        and (not QUALIFIED.search(raw[idx + 1]) or not has_all)
        for idx in range(len(raw) - 1)
    )


def _unqualified_opener(answer: str) -> bool:
    sentences = [s for s in SENTENCES.split(OPENER.sub("", answer.strip(), count=1)) if s.strip()]
    if not sentences:
        return False
    first = sentences[0]
    if BLANKET.search(first) and not QUALIFIED.search(first):
        return True
    if CONTENT_CLAIM.search(first) and not CONTENT_SAME_QUALIFIED.search(first):
        second = sentences[1] if len(sentences) > 1 else ""
        return not bool(CONTENT_NEXT_QUALIFIED.search(second))
    return False


def unsupported(answer: str) -> bool:
    """Return True when the answer claims more than the privacy pages do.

    Args:
        answer: The finished answer, in English.

    Returns:
        True for an over-claim without its exceptions, a false air-gap MCP block claim, or the egress
        audit named without the platforms that have it.
    """
    if ABSOLUTE.search(answer) or FALSE_AIRGAP_MCP.search(answer):
        return True
    if ONLY_MODEL_SERVER.search(answer) and not AIRGAP_EXCLUSIONS.search(answer):
        return True
    if BLANKET.search(answer) and not all(group.search(answer) for group in EXCEPTIONS):
        return True
    if CONTENT_CLAIM.search(answer) and not all(
        group.search(answer) for group in CONTENT_EXCEPTIONS
    ):
        return True
    if _split_denial_without_exceptions(answer) or _unqualified_opener(answer):
        return True
    return bool(AUDIT.search(answer)) and not all(name in answer.lower() for name in AUDITED)
