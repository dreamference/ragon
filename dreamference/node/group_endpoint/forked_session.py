"""A session that was forked from another one, as the FrontDoor places it (A35)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class ForkedSession:
    """The history keys of a fork and of its parent, both scoped by the user.

    Attributes:
        key: The fork's own, which its home goes by once a node had it.
        parent: The parent's, whose history the fork begins with.
    """

    key: str
    parent: str
