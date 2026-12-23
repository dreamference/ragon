"""A client's request as the FrontDoor gets it from the gate."""

import hashlib
import json
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Final, Self

from dreamference.node.group_endpoint.forward_request import TURN_METADATA, ForwardRequest
from dreamference.node.group_endpoint.placement_request import BACKGROUND, INTERACTIVE
from dreamference.node.group_endpoint.request_length import request_length
from dreamference.node.group_endpoint.session_key import named_session_key, session_group

# How `anonymous` begins.
ANONYMOUS: Final[str] = "address "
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
    """

    forward: ForwardRequest
    user: str
    session: str | None
    group: str | None
    shortest: int
    length: int
    klass: str = INTERACTIVE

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
        session = named_session_key(named, record, user)
        forward = ForwardRequest.build(path, headers, body, session, scope)
        shortest, length = request_length(record)
        group = session_group(named, user)
        return cls(forward, user, session, group, shortest, length, request_class(named, record))


def request_class(headers: Mapping[str, str], record: Mapping[str, Any]) -> str:
    """The class a request names for itself; interactive unless it says background.

    A client can only step back with it, so its word is enough.

    Args:
        headers: The client's headers, names in lower case.
        record: The request's body.
    """
    metadata = record.get("client_metadata")
    turns = (
        headers.get(TURN_METADATA),
        metadata.get(TURN_METADATA) if isinstance(metadata, dict) else None,
    )
    named: list[Any] = [headers.get(CLASS_HEADER, "").strip().lower()]
    for text in turns:
        try:
            turn = json.loads(text) if isinstance(text, str) else None
        except (ValueError, RecursionError):
            continue
        named.append(turn.get(CLASS_KEY) if isinstance(turn, dict) else None)
    return BACKGROUND if BACKGROUND in named else INTERACTIVE


def anonymous(address: str) -> str:
    """The user of a request without a credential: its machine, in a form no account has."""
    return ANONYMOUS + hashlib.sha256(address.encode()).hexdigest()
