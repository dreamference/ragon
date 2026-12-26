"""The real link keys: the node pairing's key, and the peer's public key read over the pair ssh."""

import subprocess
from pathlib import Path
from typing import Final

from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.ssh_reply import SshReply
from dreamference.node.node_pairing import NodePairing

TIMEOUT_S: Final[int] = 30
KEY_REQUEST: Final[str] = "advisor-key"  # the node dispatcher's fixed key request
KEY_TYPE: Final[str] = "ssh-ed25519"
MIN_FIELDS: Final[int] = 2
KEY_LIMIT: Final[int] = 4096


class SshLinkKeys:
    """Reads this box's pairing key and fetches the peer's public key through the trusted ssh."""

    def __init__(self, pair: AdvisorPair | None = None) -> None:
        """Args: pair: The trusted link builder."""
        self.pair = pair or AdvisorPair()

    def private_key(self) -> Path:
        """The pairing key path, created first when this box has none.

        Raises:
            RuntimeError: The key could not be created.
        """
        if NodePairing.ensure_key() is None:
            raise RuntimeError("ssh-keygen could not create the pairing key")
        return NodePairing.key_path()

    def own_public(self) -> str:
        """This box's own public pairing key, without its comment.

        Raises:
            RuntimeError: The key could not be created or read.
        """
        fields = (NodePairing.ensure_key() or "").split()
        if len(fields) < MIN_FIELDS or fields[0] != KEY_TYPE:
            raise RuntimeError("this box has no ed25519 pairing key")
        return f"{fields[0]} {fields[1]}"

    def peer_public(self, peer: str) -> str:
        """The peer's pairing public key, read over the pinned, key-only ssh link.

        Raises:
            RuntimeError: The peer is refused, did not answer, or sent something else than a key.
        """
        argv = self.pair.link_argv(peer)
        try:
            _, body = SshReply.read(
                [*argv[:-1], KEY_REQUEST], limit=KEY_LIMIT, timeout=TIMEOUT_S, keep=True
            )
            fields = body.decode("utf-8").strip().split()
        except (RuntimeError, OSError, subprocess.SubprocessError, UnicodeError) as error:
            raise RuntimeError(f"the key of {peer} could not be read: {error}") from error
        if len(fields) < MIN_FIELDS or fields[0] != KEY_TYPE:
            raise RuntimeError(f"{peer} has no ed25519 pairing key; pair it again")
        return f"{fields[0]} {fields[1]}"
