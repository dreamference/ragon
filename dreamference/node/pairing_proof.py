"""Ed25519 proof that binds the approved request key to the secondary SSH listener."""

import json
from collections.abc import Mapping
from typing import Final

from cryptography.exceptions import InvalidSignature, UnsupportedAlgorithm
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey
from cryptography.hazmat.primitives.serialization import load_ssh_private_key, load_ssh_public_key

from dreamference.node.join_transport import SERVICE_KEY, SERVICE_KEY_RETRY
from dreamference.node.node_pairing import NodePairing

SIGNED_FIELDS: Final = (
    "id",
    "receipt",
    "primary_id",
    "node_id",
    "public_key",
    "host_key",
    "ssh_user",
    "overlay_name",
)
SIGNATURE_HEX_LENGTH: Final[int] = 128


class PairingProof:
    """Signs and verifies the exact completion parameters with the submitted node key."""

    @staticmethod
    def _message(fields: Mapping[str, object]) -> bytes:
        values = [fields.get(name) for name in SIGNED_FIELDS]
        if fields.get(SERVICE_KEY) == SERVICE_KEY_RETRY:
            values.append(SERVICE_KEY_RETRY)
        return json.dumps(["ragon-node-pairing-completion-v1", *values]).encode("ascii")

    @classmethod
    def sign(cls, fields: Mapping[str, str]) -> str | None:
        """Signs from the same existing local identity key used to submit the request."""
        try:
            private = load_ssh_private_key(NodePairing.key_path().read_bytes(), password=None)
        except (OSError, ValueError, TypeError, UnsupportedAlgorithm):
            return None
        if not isinstance(private, Ed25519PrivateKey):
            return None
        return private.sign(cls._message(fields)).hex()

    @classmethod
    def verify(cls, fields: Mapping[str, object], public_key: str) -> bool:
        """Validates the secondary's proof with the public key in the approved request."""
        signature = fields.get("proof")
        if not isinstance(signature, str) or len(signature) != SIGNATURE_HEX_LENGTH:
            return False
        try:
            public = load_ssh_public_key(public_key.encode("ascii"))
            if not isinstance(public, Ed25519PublicKey):
                return False
            public.verify(bytes.fromhex(signature), cls._message(fields))
        except (ValueError, InvalidSignature):
            return False
        return True
