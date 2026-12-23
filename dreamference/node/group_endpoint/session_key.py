"""The sticky-session key of the group endpoint (SINGLE_ENDPOINT §2.1).

A pure function: the first field present names the session; the result is scoped
by user id so two users never share a key.

Ragon's clients send `thread-id`, `session-id` and `prompt_cache_key`. A sub-agent
sends its parent's `session-id` and `prompt_cache_key` but its own `thread-id`, and
it has its own history, so `thread-id` comes first. A turn, a compaction and a
resume keep it; a fork gets a new one.
"""

import hashlib
from collections.abc import Mapping
from typing import Final

LEADING_BYTES: Final[int] = 8192  # about 2,048 tokens of leading messages
USER_ROLE: Final[str] = "user"


def _text(content: object) -> str:
    """Flatten a message's content (a string or a list of parts) to text."""
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts = []
        for part in content:
            if isinstance(part, str):
                parts.append(part)
            elif isinstance(part, Mapping) and isinstance(part.get("text"), str):
                parts.append(part["text"])
        return "".join(parts)
    return ""


def _leading(body: Mapping[str, object]) -> bytes:
    """Bytes of the system prompt and the first user message."""
    out: list[str] = []
    instructions = body.get("instructions")
    if isinstance(instructions, str):
        out.append("system:" + instructions)
    messages = body.get("messages")
    if not isinstance(messages, list):
        messages = body.get("input")
    if isinstance(messages, str):
        messages = [{"role": "user", "content": messages}]
    seen_user = False
    for message in messages if isinstance(messages, list) else []:
        if not isinstance(message, Mapping):
            continue
        role = message.get("role")
        if role in ("system", "developer"):
            out.append(f"{role}:{_text(message.get('content'))}")
        elif role == USER_ROLE:
            out.append("user:" + _text(message.get("content")))
            seen_user = True
        if seen_user:
            break
    return "\x00".join(out).encode("utf-8")[:LEADING_BYTES]


def _session(
    headers: Mapping[str, str], body: Mapping[str, object], response_keys: Mapping[str, str] | None
) -> str:
    """The first field that names the session, with its name; empty when none does."""
    lower = {str(k).lower(): v for k, v in headers.items()}

    def header(name: str) -> str:
        value = lower.get(name)
        return value.strip() if isinstance(value, str) else ""

    def field(name: str) -> str:
        value = body.get(name)
        return value.strip() if isinstance(value, str) else ""

    previous = field("previous_response_id")
    known = (response_keys or {}).get(previous, "") if previous else ""
    session = header("session-id") or header("session_id")
    if header("thread-id"):
        return "thread-id:" + header("thread-id")
    if session:
        return "session_id:" + session
    if field("prompt_cache_key"):
        return "prompt_cache_key:" + field("prompt_cache_key")
    if previous:
        return known or "previous_response_id:" + previous
    if header("x-ragon-session"):
        return "x-ragon-session:" + header("x-ragon-session")
    return ""


def _digest(user: str, source: str) -> str:
    return hashlib.sha256(f"{user}\x00{source}".encode()).hexdigest()


def named_session_key(
    headers: Mapping[str, str], body: Mapping[str, object], user: str
) -> str | None:
    """Derive the session key of a request that names its session; None when it does not.

    The placement policy takes this one: a request without a session id has no home (A65).

    Args:
        headers: Request headers (names matched case-insensitively).
        body: The parsed JSON body.
        user: The user id the key is scoped by.

    Returns:
        `session_key`'s answer, or None where that would be a hash of the leading messages.
    """
    source = _session(headers, body, None)
    return _digest(user, source) if source else None


def session_key(
    headers: Mapping[str, str],
    body: Mapping[str, object],
    user: str,
    response_keys: Mapping[str, str] | None = None,
) -> str:
    """Derive the session key of a request.

    Args:
        headers: Request headers (names matched case-insensitively).
        body: The parsed JSON body.
        user: The user id the key is scoped by.
        response_keys: Optional response id to session key table (the primary's
            24 h memory); a ``previous_response_id`` found there yields that key.

    Returns:
        A hex digest, stable for requests sharing a cached prefix.
    """
    source = _session(headers, body, response_keys)
    return _digest(user, source or "leading:" + _leading(body).decode("utf-8", "replace"))


def session_group(headers: Mapping[str, str], user: str) -> str | None:
    """Derive the session group of a request, which only the cap on a user's sessions counts.

    A sub-agent has its own thread id, and so its own history, but sends its parent's
    ``session-id``: the two are one session of the user.

    Args:
        headers: Request headers (names matched case-insensitively).
        user: The user id the group is scoped by.

    Returns:
        A hex digest, or None when the request names no session.
    """
    lower = {str(k).lower(): v for k, v in headers.items()}
    for name in ("session-id", "session_id"):
        value = lower.get(name)
        if isinstance(value, str) and value.strip():
            return hashlib.sha256(f"{user}\x00session_id:{value.strip()}".encode()).hexdigest()
    return None
