"""Wire paths for pairing requests and the legacy join transport (row A11)."""

import secrets
from typing import Any, Final, Protocol

PAIRING_REQUESTS_PATH: Final[str] = "/ragon/v1/nodes/pairing/requests"
PAIRING_STATUS_PATH: Final[str] = "/ragon/v1/nodes/pairing/status"
PAIRING_APPROVE_PATH: Final[str] = "/ragon/v1/nodes/pairing/approve"
PAIRING_MESSENGER_PATH: Final[str] = "/ragon/v1/nodes/pairing/messenger"

CODE_GROUPS: Final[int] = 4
GROUP_LEN: Final[int] = 4
ALPHABET: Final[str] = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"  # no 0/O/1/I/L


def comparison_code() -> str:
    """Generates a display code using the existing human-readable alphabet."""
    return "-".join(
        "".join(secrets.choice(ALPHABET) for _ in range(GROUP_LEN)) for _ in range(CODE_GROUPS)
    )


class JoinTransport(Protocol):
    """The five calls of a join; tests give a fake, the real one runs over the pairing."""

    def redeem(self, code: str) -> dict[str, Any] | None:
        """Ask the primary to redeem the code; its grant (node id, name, model) or None.

        The channel must authenticate the primary (a pinned host key or the QR's node id), never
        a bare address: the code is sent to whatever answers. The primary is told this box's node
        id and pairing public key (`JoinCode.redeem`).
        """

    def pair(self, grant: dict[str, Any]) -> bool:
        """Pair the two nodes over SSH (the restricted key)."""

    def set_primary(self, node_id: str) -> None:
        """Pin the primary on this node."""

    def sync_model(self, model: str | None) -> bool:
        """Copy the model from the primary over the pairing."""

    def check(self) -> bool:
        """Whether this node answers as a member of the group."""
