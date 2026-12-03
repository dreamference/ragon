"""What the new box does with the primary once a join code is accepted (row A11)."""

from typing import Any, Protocol


class JoinTransport(Protocol):
    """The five calls of a join; tests give a fake, the real one runs over the pairing."""

    def redeem(self, code: str) -> dict[str, Any] | None:
        """Ask the primary to redeem the code; its grant (node id, name, model) or None."""

    def pair(self, grant: dict[str, Any]) -> bool:
        """Pair the two nodes over SSH (the restricted key)."""

    def set_primary(self, node_id: str) -> None:
        """Pin the primary on this node."""

    def sync_model(self, model: str | None) -> bool:
        """Copy the model from the primary over the pairing."""

    def check(self) -> bool:
        """Whether this node answers as a member of the group."""
