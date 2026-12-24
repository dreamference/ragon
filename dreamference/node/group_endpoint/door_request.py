"""A client's request as the FrontDoor gets it from the gate."""

import hashlib
import json
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Final, Self

from dreamference.node.group_endpoint.conversation_start import ConversationStart
from dreamference.node.group_endpoint.forked_session import ForkedSession
from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.node.group_endpoint.placement_request import BACKGROUND, INTERACTIVE
from dreamference.node.group_endpoint.request_length import request_length
from dreamference.node.group_endpoint.session_key import (
    conversation_start,
    named_session_key,
    parent_session_key,
    session_group,
    turn_metadata,
)

# How `anonymous` begins.
ANONYMOUS: Final[str] = "address "
# What stands between the base and the adapter in a model id (`model_gate_adapters.py`).
ADAPTER: Final[str] = "+"
# How work that nobody waits for says so: `ragon` sends the header with every request of an
# automation or a benchmark run (ragon-rs/src/request_class.rs), and a heartbeat, which runs in the
# user's own session, names the key in its turn's metadata.
CLASS_HEADER: Final[str] = "x-ragon-class"
CLASS_KEY: Final[str] = "ragon_class"


@dataclass(frozen=True)
class DoorRequest:
    """One model request and whose it is.

    Attributes:
        forward: What a node gets: nothing in it names the user.
        user: The user, for the session table and the queue. It stays on the primary.
        session: The key of its history; None when the request names no session.
        group: The session it counts as for the cap on a user's sessions.
        shortest: The tokens it has at least.
        length: The tokens it may well have.
        klass: Its class, which decides who goes first and how long it may wait: `request_class`.
        start: Without a session: the start of its conversation, if it has one.
        parent: The key of the session its session was forked from; None when it is no fork.
    """

    forward: ForwardRequest
    user: str
    session: str | None
    group: str | None
    shortest: int
    length: int
    klass: str = INTERACTIVE
    start: ConversationStart | None = None
    parent: str | None = None

    @property
    def history(self) -> str | ForkedSession | ConversationStart | None:
        """What says where the history of its session may be, for the placement."""
        if self.session and self.parent:
            return ForkedSession(self.session, self.parent)
        return self.session or self.start

    @classmethod
    def build(
        cls,
        path: str,
        headers: list[tuple[bytes, bytes]],
        body: bytes,
        user: str,
        scope: str | None,
    ) -> Self:
        """Make it from what the client sent.

        Args:
            path: The client's path.
            headers: The client's headers, names in lower case.
            body: The whole body, after the gate's own rules.
            user: Who sent it.
            scope: The share scope the gate derived from the caller, or None.

        Raises:
            ValueError: It is not a request that any node could answer.
        """
        named: Mapping[str, str] = {
            name.decode("latin-1"): value.decode("latin-1") for name, value in headers
        }
        record = json.loads(body)
        if not isinstance(record, dict):
            raise ValueError("the body is not a JSON object")
        if ADAPTER in str(record.get("model")):
            raise ValueError("a node has no adapters")
        session = named_session_key(named, record, user)
        forward = ForwardRequest.build(path, headers, body, session, scope)
        shortest, length = request_length(record)
        start = None if session else conversation_start(record, user)
        group = session_group(named, user)
        parent = parent_session_key(named, record, user)
        klass = request_class(named, record)
        return cls(forward, user, session, group, shortest, length, klass, start, parent)


def request_class(headers: Mapping[str, str], record: Mapping[str, Any]) -> str:
    """The class a request names for itself; interactive unless it says background.

    A client can only step back with it, so its word is enough.

    Args:
        headers: The client's headers, names in lower case.
        record: The request's body.
    """
    named: list[object] = [headers.get(CLASS_HEADER, "").strip().lower()]
    named += [turn.get(CLASS_KEY) for turn in turn_metadata(headers, record)]
    return BACKGROUND if BACKGROUND in named else INTERACTIVE


def anonymous(address: str) -> str:
    """The user of a request without a credential: its machine, in a form no account has."""
    return ANONYMOUS + hashlib.sha256(address.encode()).hexdigest()
