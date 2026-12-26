"""The record that ties the advisor's endpoint to the node pairing it was set up under.

`link.bind` holds a SHA-256 over the peer, the engine address, the CA path and the CA's bytes, and the
pairing's key files (`link.key`, `link.peers`). The launcher and the hook recompute it before they
treat the endpoint as paired: a state file whose address or CA was edited, a CA file replaced, or a
state copied from another box without its pairing keys no longer matches. The same algorithm is in
`ragon-rs/advise/src/setup.rs` (`binding_digest`); a shared test vector pins the two together.
"""

import hashlib
from pathlib import Path
from typing import Final

BIND_NAME: Final[str] = "link.bind"
KEY_NAME: Final[str] = "link.key"
PEERS_NAME: Final[str] = "link.peers"
NEXT_NAME: Final[str] = "link.next"  # a middle stage only: the key of the stage behind it
LINK_FILES: Final[tuple[str, ...]] = (KEY_NAME, PEERS_NAME, NEXT_NAME, BIND_NAME)
TAG: Final[bytes] = b"ragon-advisor-link-binding-v1"
LEN_BYTES: Final[int] = 8


class LinkBinding:
    """Computes and records the endpoint-to-pairing binding."""

    @staticmethod
    def digest(peer: str, url: str, ca_file: str, ca_bytes: bytes, key: bytes, peers: bytes) -> str:
        """The hex SHA-256 over the length-prefixed parts."""
        hasher = hashlib.sha256()
        for part in (TAG, peer.encode(), url.encode(), ca_file.encode(), ca_bytes, key, peers):
            hasher.update(len(part).to_bytes(LEN_BYTES, "big"))
            hasher.update(part)
        return hasher.hexdigest()

    @classmethod
    def write(cls, root: Path, peer: str, url: str, ca_file: str) -> None:
        """Records the binding of the files beside the state (call after the key files are written).

        Raises:
            OSError: A key file or the CA file named by `ca_file` cannot be read.
        """
        from dreamference.advisor.setup_snapshot import SetupSnapshot

        ca_bytes = Path(ca_file).read_bytes() if ca_file else b""
        value = cls.digest(
            peer,
            url,
            ca_file,
            ca_bytes,
            (root / KEY_NAME).read_bytes(),
            (root / PEERS_NAME).read_bytes(),
        )
        SetupSnapshot.write_private(root / BIND_NAME, f"{value}\n".encode())
