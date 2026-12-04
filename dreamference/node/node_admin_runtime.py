"""Production signing and paired SSH resolution for the primary's Admin runner."""

import base64
import json
import os
import tempfile
from pathlib import Path
from typing import Final, TextIO

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import rsa

from dreamference.accounts.accounts_jwt import KEY_BITS, KEY_FILE, AccountsJwt
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.node_settings import NodeSettings

# An OpenSSH public-key comment. Older receivers ignore it and still pair normally.
PIN_COMMENT: Final[str] = "ragon-admin-primary-v1"
REQUEST_LIMIT: Final[int] = 8192
SIGN: Final[str] = "sign"
RESOLVE: Final[str] = "resolve"


class NodeAdminRuntime:
    """Serves the web primary's local signer and resolver, and installs the member's pin."""

    @classmethod
    def signer(cls) -> AccountsJwt:
        """Loads the account signing key on the configured primary."""
        if not NodeSettings.auth_primary() or NodeSettings.pinned_primary():
            raise ValueError("This node is not the Admin primary.")
        from dreamference.node.node_admin_hop import ENVELOPE_ISSUER

        return AccountsJwt(AccountsStore.default_path().parent / KEY_FILE, issuer=ENVELOPE_ISSUER)

    @classmethod
    def pairing_key(cls, key: str, member: str) -> str:
        """Adds the primary's public verification key to a key sent over an ordinary SSH login."""
        if not NodeSettings.auth_primary() or NodeSettings.pinned_primary():
            return key
        primary = NodeIdentity.read()
        if not primary or primary == member:
            return key
        der = cls.signer().public.public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        return f"{key.strip()} {PIN_COMMENT}:{primary}:{member}:{base64.b64encode(der).decode()}"

    @classmethod
    def pin_pairing_key(cls, key: str, member: str | None) -> bool:
        """Pins the key from authenticated node authorization, preserving any established pin."""
        comment = key.strip().split()[-1]
        if not comment.startswith(f"{PIN_COMMENT}:"):
            return True
        try:
            _, primary, target, encoded = comment.split(":", 3)
            pinned = NodeSettings.pinned_primary()
            if (
                not NODE_ID.fullmatch(primary)
                or primary == target
                or target != member
                or NodeSettings.auth_primary()
                or (pinned and pinned != primary)
            ):
                return False
            public = serialization.load_der_public_key(base64.b64decode(encoded, validate=True))
            if not isinstance(public, rsa.RSAPublicKey) or public.key_size < KEY_BITS:
                return False
            pem = public.public_bytes(
                serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
            )
            from dreamference.node.node_admin_hop import NodeAdminHop

            return cls.keep_pin(NodeAdminHop.primary_key_path(), pem)
        except (OSError, ValueError):
            return False

    @staticmethod
    def keep_pin(path: Path, pem: bytes) -> bool:
        """Creates the pin once or accepts a repeat pairing with exactly the same RSA key."""
        path.parent.mkdir(parents=True, exist_ok=True)
        descriptor, staged = tempfile.mkstemp(dir=path.parent)
        try:
            # Close the staging file before linking it on Windows.
            with os.fdopen(descriptor, "wb") as file:
                file.write(pem)
            try:
                os.link(staged, path)
            except FileExistsError:
                return path.read_bytes() == pem
        finally:
            Path(staged).unlink()
        return True

    @staticmethod
    def resolve(node: str) -> list[str] | None:
        """Returns the existing strict SSH argv by node ID, or None when the node is off-network."""
        record = json.loads(NodePairing.record_path(node).read_text())
        if not isinstance(record, dict) or record.get("node") != node:
            raise ValueError("Invalid pairing record.")
        try:
            command = NodePairing.ssh_command(record, "")
            return [*command[:-2], "--", command[-2]]
        except LookupError:
            return None

    @classmethod
    def run(cls, source: TextIO, destination: TextIO) -> int:
        """Handles one local JSON request from the production web runtime."""
        try:
            request = json.loads(source.read(REQUEST_LIMIT))
            if not isinstance(request, dict):
                return 1
            if request.get("op") == SIGN:
                claims = request.get("claims")
                signer = cls.signer()
                if not isinstance(claims, dict) or claims.get("iss") != signer.issuer:
                    return 1
                answer: object = signer.sign(claims)
            elif request.get("op") == RESOLVE and isinstance(request.get("node"), str):
                if not NodeSettings.auth_primary() or NodeSettings.pinned_primary():
                    return 1
                answer = cls.resolve(request["node"])
            else:
                return 1
        except (KeyError, OSError, TypeError, ValueError):
            return 1
        destination.write(json.dumps(answer) + "\n")
        return 0
