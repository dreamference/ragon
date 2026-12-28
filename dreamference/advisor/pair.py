"""The advisor pair link: trust through the node pairing and its key, carried over encrypted ssh.

Rulings 37, 38: the two advisor boxes find each other the way paired nodes do and trust only
a box the owner has paired (key and pinned host key); the link between them is the same ssh the
node pairing uses, limited to authenticated-encryption ciphers.
"""

import sys
from collections.abc import Callable
from typing import Any, Final

from dreamference.advisor.pair_refused_error import PairRefusedError
from dreamference.advisor.peer import Peer
from dreamference.node.node_pairing import NodePairing

MACOS: Final[str] = "darwin"
REQUEST: Final[str] = "advisor-pair"
CIPHERS: Final[str] = "chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes128-gcm@openssh.com"


class AdvisorPair:
    """Finds the peer among the paired nodes, trusts it, and builds its encrypted link."""

    def __init__(
        self, resolve: Callable[[dict[str, Any]], str | None] = NodePairing.resolve
    ) -> None:
        """Args: resolve: Gives the address a paired node answers at now (the node pairing's)."""
        self._resolve = resolve

    def trust(self, peer: str) -> Peer:
        """Returns the paired node `peer` (name or id) when its host key is pinned.

        Raises:
            PairRefusedError: The box is not paired, or no host key is pinned for it.
        """
        for record in NodePairing.paired():
            if peer in (record["name"], record["node"]):
                return self._pinned(record)
        how = "ragon node pair" if sys.platform == MACOS else "ragon-admin node"
        raise PairRefusedError(f"{peer} is not paired; pair it with {how} first")

    @staticmethod
    def _pinned(record: dict[str, Any]) -> Peer:
        """The peer for `record`, refused when its host key is not pinned."""
        # The pairing's own lookup: it also finds a name that OpenSSH stored as a hash.
        if not any(NodePairing._pinned_host_keys(NodePairing.known_hosts(), record["node"])):
            raise PairRefusedError(f"{record['name']} has no pinned host key; pair it again")
        return Peer(record["node"], record["name"], NodePairing.key_path(), record)

    def address(self, peer: str) -> str | None:
        """The address the trusted `peer` answers at now, or None when it is not on the network."""
        return self._resolve(self.trust(peer).record)

    def link_argv(self, peer: str) -> list[str]:
        """The ssh command that carries the pair link to `peer`.

        Strict host key (pinned), key only, no password, no compression, authenticated-encryption
        ciphers only.

        Raises:
            PairRefusedError: The peer is not trusted, or not on the network.
        """
        trusted = self.trust(peer)
        try:  # the link does not go through `ssh_command`
            NodePairing.check_old_pairing(trusted.record)
        except LookupError as error:
            raise PairRefusedError(str(error)) from error
        address = self._resolve(trusted.record)
        if address is None:
            raise PairRefusedError(f"{trusted.name} is not on the network")
        return [
            "ssh",
            *NodePairing.ssh_options(trusted.record),
            "-o",
            f"Ciphers={CIPHERS}",
            "-o",
            "PasswordAuthentication=no",
            "-o",
            "Compression=no",
            f"{trusted.record['user']}@{address}",
            REQUEST,
        ]
