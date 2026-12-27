"""The seam that gives the stage link its mutual-TLS keys."""

from pathlib import Path
from typing import Protocol


class LinkKeys(Protocol):
    """This box's pairing key and the public key of the peer it pins."""

    def private_key(self) -> Path:
        """The OpenSSH ed25519 private key file this box proves."""

    def own_public(self) -> str:
        """The `ssh-ed25519 AAAA...` line of this box's own key.

        Raises:
            RuntimeError: There is no such key.
        """

    def peer_public(self, peer: str) -> str:
        """The `ssh-ed25519 AAAA...` line of `peer`'s key.

        Raises:
            RuntimeError: The key could not be read or is not an ed25519 public key.
        """
