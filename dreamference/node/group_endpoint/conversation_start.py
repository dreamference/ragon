"""What the FrontDoor knows of a conversation whose requests name no session (A34)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class ConversationStart:
    """The start of a conversation, which each of its turns repeats.

    Attributes:
        key: Its fingerprint, scoped by the user. Conversations that begin alike share it, so it
            only says where the history may be. It stays on the primary.
        later: The request is not the first turn: only then a node may have the history.
    """

    key: str
    later: bool
