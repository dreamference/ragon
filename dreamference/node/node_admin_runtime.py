"""Production signing and paired SSH resolution for the primary's Admin runner."""

import base64
import contextlib
import json
import os
import tempfile
from collections.abc import Iterator
from pathlib import Path
from typing import Final, TextIO

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import rsa

from dreamference.accounts.accounts_jwt import KEY_BITS, KEY_FILE, AccountsJwt
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.file_lock import FileLock
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.node_settings import NodeSettings

# An OpenSSH public-key comment. Older receivers ignore it and still pair normally.
PIN_COMMENT: Final[str] = "ragon-admin-primary-v1"
PIN_HEADER: Final[bytes] = b"Primary-Node: "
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

    @staticmethod
    def pin_bytes(primary: str, pem: bytes) -> bytes:
        """One record so pairing, move snapshots and rollback carry the id with its key."""
        return PIN_HEADER + primary.encode("ascii") + b"\n" + pem

    @staticmethod
    def read_pin(path: Path) -> tuple[str, bytes]:
        """Reads the id and PEM from one snapshot. A legacy bare PEM has no id."""
        record = path.read_bytes()
        if record.startswith(b"-----BEGIN PUBLIC KEY-----"):
            return "", record
        line, _, pem = record.partition(b"\n")
        primary = line.removeprefix(PIN_HEADER).decode("ascii")
        if not line.startswith(PIN_HEADER) or not NODE_ID.fullmatch(primary):
            raise ValueError("Invalid Admin primary pin.")
        return primary, pem

    @staticmethod
    @contextlib.contextmanager
    def pin_lock() -> Iterator[Path]:
        """Serializes pairing with an operator changing the followed primary."""
        from dreamference.node.node_admin_hop import NodeAdminHop

        path = NodeAdminHop.primary_key_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.with_suffix(".lock").open("a+b") as lock:
            FileLock.lock(lock)
            yield path

    @classmethod
    def choose_primary(cls, primary: str | None) -> bool:
        """Sets the chosen role. Clears prior Admin trust before a role change can take effect."""
        with cls.pin_lock() as path:
            follows = NodeSettings.pinned_primary()
            same = (
                (not NodeSettings.auth_primary() and follows == primary)
                if primary
                else (NodeSettings.auth_primary() and not follows)
            )
            cleared = False
            if path.exists():
                try:
                    bound, _ = cls.read_pin(path)
                except ValueError:
                    bound = ""
                if primary and primary == bound and NodeSettings.primary_unchosen():
                    same = True
                cleared = not same or bool(primary and bound and bound != primary)
            if cleared:
                path.unlink()
            if primary:
                NodeSettings.set_pinned_primary(primary)
            else:
                NodeSettings.set_self_primary()
            return cleared

    @classmethod
    def follow_authorized_primary(cls, primary: str) -> bool:
        """Follows the approved, locally pinned primary without replacing another role."""
        with cls.pin_lock() as path:
            if not (NodeSettings.primary_unchosen() or NodeSettings.pinned_primary() == primary):
                return False
            if not path.is_file() or cls.read_pin(path)[0] != primary:
                return False
            if NodeSettings.pinned_primary() != primary:
                NodeSettings.set_pinned_primary(primary)
        return True

    @classmethod
    def pairing_refusal(
        cls, key: str, member: str | None, *, persist_pin: bool = True
    ) -> str | None:
        """Validates the Admin signing key, pinning it only for full authorization."""
        comment = key.strip().split()[-1]
        if not comment.startswith(f"{PIN_COMMENT}:"):
            return None
        invalid = "Could not pin the primary Admin signing key."
        try:
            _, primary, target, encoded = comment.split(":", 3)
            if not NODE_ID.fullmatch(primary) or primary == target or target != member:
                return invalid
            public = serialization.load_der_public_key(base64.b64decode(encoded, validate=True))
            if not isinstance(public, rsa.RSAPublicKey) or public.key_size < KEY_BITS:
                raise ValueError(invalid)
            pem = public.public_bytes(
                serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
            )
            with cls.pin_lock() as path:
                conflict = cls.pairing_conflict(primary, path)
                if conflict is not None:
                    return conflict
                if not persist_pin:
                    return invalid if path.exists() and cls.read_pin(path)[1] != pem else None
                return None if cls.keep_pin(path, primary, pem) else invalid
        except (OSError, ValueError):
            return invalid

    @classmethod
    def pairing_conflict(cls, primary: str, path: Path) -> str | None:
        """Names the explicit role change when the accounts role or stored Admin pin conflicts."""
        remedy = f"Run `ragon-admin node primary {primary}` here first, then repeat `node add`."
        if NodeSettings.auth_primary():
            return f"This node is itself an accounts primary. {remedy}"
        follows = NodeSettings.pinned_primary()
        if follows and follows != primary:
            return f"This node follows {follows}. {remedy}"
        if path.exists():
            bound, _ = cls.read_pin(path)
            if bound and bound != primary:
                return f"This node holds the Admin pin for {bound}. {remedy}"
        return None

    @classmethod
    def keep_pin(cls, path: Path, primary: str, pem: bytes) -> bool:
        """Under the pin lock, create the record or upgrade a matching legacy PEM."""
        if path.exists():
            previous, key = cls.read_pin(path)
            if key != pem or previous:
                return (previous, key) == (primary, pem)
        descriptor, staged = tempfile.mkstemp(dir=path.parent)
        try:
            with os.fdopen(descriptor, "wb") as file:
                file.write(cls.pin_bytes(primary, pem))
            Path(staged).replace(path)
        finally:
            Path(staged).unlink(missing_ok=True)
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
