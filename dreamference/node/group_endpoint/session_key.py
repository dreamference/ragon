"""The sticky-session key of the group endpoint (SINGLE_ENDPOINT §2.1).

A pure function: the first field present names the session; the result is scoped
by user id so two users never share a key.

Ragon's clients send `thread-id`, `session-id` and `prompt_cache_key`. A sub-agent
sends its parent's `session-id` and `prompt_cache_key` but its own `thread-id`, and
it has its own history, so `thread-id` comes first. A turn, a compaction and a
resume keep it; a fork gets a new one.
"""

import hashlib
import json
from collections.abc import Iterator, Mapping
from typing import Final

from dreamference.node.group_endpoint.conversation_start import ConversationStart
from dreamference.node.group_endpoint.forward_request import TURN_METADATA

USER_ROLE: Final[str] = "user"
FORKED_FROM: Final[str] = "forked_from_thread_id"
ASKING_ROLES: Final[tuple[str, ...]] = ("system", "developer", USER_ROLE)


def _text(content: object) -> str:
    """Flatten a message's content (a string or a list of parts) to text; an image as it came."""
    if not isinstance(content, list):
        return content if isinstance(content, str) else ""
    texts = [part.get("text") if isinstance(part, Mapping) else part for part in content]
    return "".join(
        text if isinstance(text, str) else json.dumps(part, sort_keys=True)
        for text, part in zip(texts, content, strict=True)
    )


def _start(body: Mapping[str, object]) -> tuple[str | None, bool]:
    """What a conversation begins with: all that stands before the model's first answer.

    Every later turn repeats it. All of it counts: clients with a long system prompt, or with a
    first message of their own, differ only behind that.

    Returns:
        That text, None without a message of the user, and whether an answer follows it.
    """
    said = [f"system:{_text(body[name])}" for name in ("instructions", "system") if body.get(name)]
    messages = body.get("messages")
    if not isinstance(messages, list):
        messages = body.get("input")
    if isinstance(messages, str):
        messages = [{"role": USER_ROLE, "content": messages}]
    asked = answered = False
    for message in messages if isinstance(messages, list) else []:
        role = message.get("role") if isinstance(message, Mapping) else None
        if role not in ASKING_ROLES:
            answered = True
            break
        said.append(f"{role}:{_text(message.get('content'))}")
        asked = asked or role == USER_ROLE
    return (json.dumps(said) if asked else None), answered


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

    The placement policy takes this one, and `conversation_start` for a request without a session id.

    Args:
        headers: Request headers (names matched case-insensitively).
        body: The parsed JSON body.
        user: The user id the key is scoped by.

    Returns:
        `session_key`'s answer, or None where that would be a hash of the start.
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
    return _digest(user, source or f"start:{_start(body)[0] or ''}")


def conversation_start(body: Mapping[str, object], user: str) -> ConversationStart | None:
    """Derive the fingerprint of a conversation's start, for a request without a session id (A34).

    Two conversations of a user that begin with the same words have the same one, so it is only a
    hint where the history may be. It is not a session: it must not go to a node as one.

    Args:
        body: The parsed JSON body.
        user: The user id the key is scoped by.

    Returns:
        It with a hex digest as its key; None when the body has no message of the user.
    """
    start, answered = _start(body)
    return None if start is None else ConversationStart(_digest(user, f"start:{start}"), answered)


def turn_metadata(
    headers: Mapping[str, str], body: Mapping[str, object]
) -> Iterator[dict[str, object]]:
    """What a client says about its turn: in a header, in the body's `client_metadata`, or in both.

    What cannot be read is left out.

    Args:
        headers: Request headers, names in lower case.
        body: The parsed JSON body.
    """
    metadata = body.get("client_metadata")
    texts = (
        headers.get(TURN_METADATA),
        metadata.get(TURN_METADATA) if isinstance(metadata, Mapping) else None,
    )
    for text in texts:
        try:
            turn = json.loads(text) if isinstance(text, str) else None
        except (ValueError, RecursionError):
            continue
        if isinstance(turn, dict):
            yield turn


def parent_session_key(
    headers: Mapping[str, str], body: Mapping[str, object], user: str
) -> str | None:
    """Derive the key of the session that a request's session was forked from (A35).

    Every request of a fork names its parent's thread in Codex's turn metadata, which is sent as a
    header and in the body's `client_metadata`; a sub-agent's request does not.

    Args:
        headers: Request headers, names in lower case.
        body: The parsed JSON body.
        user: The user id the key is scoped by, so nobody follows another user's session.

    Returns:
        What `named_session_key` gives for the parent's requests, or None for a session that is no
        fork or whose metadata cannot be read.
    """
    for turn in turn_metadata(headers, body):
        parent = turn.get(FORKED_FROM)
        if isinstance(parent, str) and parent.strip():
            return _digest(user, "thread-id:" + parent.strip())
    return None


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
