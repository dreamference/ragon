"""Production signing and paired SSH resolution for the primary's Admin runner."""

import base64
import contextlib
import json
import os
import sys
import tempfile
import uuid
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final, TextIO

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import rsa

from dreamference.accounts.accounts_envelope_jwt import AccountsEnvelopeJwt
from dreamference.accounts.accounts_jwt import KEY_BITS, AccountsJwt
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.file_lock import FileLock
from dreamference.node.certificate_identity import (
    current_authority,
    replace_pin,
    same_authority,
    single_certificate,
)
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID, PAIRING_NOTE_PREFIX, PAIRING_PREFIX, NodePairing
from dreamference.node.node_settings import NODE_ID_PATTERN, NodeSettings

# An OpenSSH public-key comment. Older receivers ignore it and still pair normally.
PIN_COMMENT: Final[str] = "ragon-admin-primary-v1"
PIN_HEADER: Final[bytes] = b"Primary-Node: "
REQUEST_LIMIT: Final[int] = 8192
SIGN: Final[str] = "sign"
RESOLVE: Final[str] = "resolve"
# In the trust a primary pushes: the tag of its pairing key. An earlier primary sends none.
KEY_TAG: Final[str] = "key_tag"
# The primary names the push to run again: only it knows the address and the user.
PUSHED_KEY_GONE: Final[str] = "The primary's SSH key was removed here during the pairing."


class NodeAdminRuntime:
    """Serves the web primary's local signer and resolver, and installs the member's pin."""

    @classmethod
    def signer(cls) -> AccountsJwt:
        """Loads the account signing key on the configured primary."""
        if not NodeSettings.auth_primary() or NodeSettings.pinned_primary():
            raise ValueError("This node is not the Admin primary.")
        from dreamference.node.node_admin_hop import ENVELOPE_ISSUER

        return AccountsEnvelopeJwt.open(AccountsStore.default_path().parent, ENVELOPE_ISSUER)

    @classmethod
    def pairing_key(cls, key: str, member: str) -> str:
        """Adds the primary's public verification key to a key sent over an ordinary SSH login."""
        if not NodeSettings.auth_primary() or NodeSettings.pinned_primary():
            return key
        primary = NodeIdentity.read()
        if not primary or primary == member:
            return key
        return f"{key.strip()} {PIN_COMMENT}:{primary}:{member}:{cls._encoded_signer()}"

    @classmethod
    def _encoded_signer(cls) -> str:
        key = cls.signer().public
        if not isinstance(key, rsa.RSAPublicKey) or key.key_size < KEY_BITS:
            raise ValueError("Invalid Admin pairing key.")
        der = key.public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        return base64.b64encode(der).decode("ascii")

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
            return cls.choose_under_lock(primary, path)

    @classmethod
    def choose_under_lock(cls, primary: str | None, path: Path) -> bool:
        """Changes the local membership while the caller owns the Admin pin lock."""
        from dreamference.node.node_leave import NodeLeave
        from dreamference.node.node_primary_only import CLOSED, NodePrimaryOnly

        NodeLeave.finish_retirement(path)
        follows = NodeSettings.pinned_primary()
        same = (
            (not NodeSettings.auth_primary() and follows == primary)
            if primary
            else (NodeSettings.auth_primary() and not follows)
        )
        cleared = False
        bound = ""
        if path.exists():
            try:
                bound, _ = cls.read_pin(path)
            except ValueError:
                bound = ""
            if primary and primary == bound and NodeSettings.primary_unchosen():
                same = True
            cleared = not same or bool(primary and bound and bound != primary)
        certified = NodePrimaryOnly.on() or NodeSettings.read_value(CLOSED) is True
        waiting = NodeSettings.unpaired()
        remembered = NodeSettings.read_value("former_primary") if waiting else None
        former = (
            remembered
            if isinstance(remembered, str) and NODE_ID_PATTERN.fullmatch(remembered)
            else ""
        )
        # Older settings did not record the issuer when an expired request cleared the pin.
        orphaned = waiting and (former or any(file.is_file() for file in NodeLeave.files("")))
        previous = cleared or follows or certified or NodeSettings.auth_primary() or orphaned
        if primary and previous and (cleared or not same):
            former = bound or follows or former
            former = former or (cls._primary_from_pairing_keys() if certified else "")
            if former != primary:
                NodeLeave.change_primary(path, former, primary, certified=certified)
                return True
            same = True
            cleared = False
        if (
            primary is None
            and not same
            and (cleared or follows or NodeSettings.unpaired() or certified)
        ):
            NodeLeave.end_for_primary(path)
        if cleared or not same:
            NodeSettings.set_pairing("")
        if primary:
            NodeSettings.set_pinned_primary(primary)
        else:
            NodeSettings.set_self_primary()
        return cleared

    @staticmethod
    def _primary_from_pairing_keys() -> str:
        """A roleless member that lost its Admin pin may still have the primary's named SSH key."""
        from dreamference.node.node_pairing import ROLE_KEY_PREFIX
        from dreamference.node.node_serve import NodeServe

        # A role-only key is of the primary that this node replaced, not of one that it follows.
        named = {
            name
            for tag, name in NodeServe.paired_keys().items()
            if name and not tag.startswith(ROLE_KEY_PREFIX)
        }
        return named.pop() if len(named) == 1 else ""

    @staticmethod
    def followed() -> str:
        """The primary this node follows, or whose Admin pin it holds; empty without one."""
        from dreamference.node.node_admin_hop import NodeAdminHop

        path = NodeAdminHop.primary_key_path()
        return NodeSettings.pinned_primary() or (
            NodeAdminRuntime.read_pin(path)[0] if path.is_file() else ""
        )

    @classmethod
    def end_waiting(cls) -> None:
        """An unpaired node follows its pinned primary, called once that primary's key has worked."""
        if not NodeSettings.unpaired():
            return
        with cls.pin_lock() as path:
            try:
                primary = cls.read_pin(path)[0] if path.is_file() else ""
            except ValueError:
                return
        if primary:
            cls.follow_authorized_primary(primary, NodeSettings.pairing())

    @classmethod
    def follow_authorized_primary(
        cls, primary: str, pairing: str, followed: Callable[[], None] = lambda: None
    ) -> bool:
        """Follows the approved, locally pinned primary without replacing another role.

        Args:
            primary: The primary's id.
            pairing: The approved request's id, which the primary has in its record too.
            followed: Runs once this node follows it, before another choice can be made.
        """
        with cls.pin_lock() as path:
            if not (NodeSettings.primary_unchosen() or NodeSettings.pinned_primary() == primary):
                return False
            if not path.is_file() or cls.read_pin(path)[0] != primary:
                return False
            if NodeSettings.pinned_primary() != primary:
                NodeSettings.set_pinned_primary(primary)
            NodeSettings.set_pairing(pairing)
            followed()
        return True

    @classmethod
    def unfollow_without_key(cls, primary: str, gone: Callable[[], bool]) -> bool:
        """Stops following a primary whose SSH key is no longer here, so that it can pair again.

        Args:
            primary: The primary's id. A node that follows another one, or none, stays as it is.
            gone: Looks for the key, under the pin lock.

        Returns:
            bool: What `gone` answered.
        """
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.node_certificate_receiver import NodeCertificateReceiver

        with cls.pin_lock() as path:
            if not gone():
                return False
            follows = NodeSettings.pinned_primary()
            if cls.followed() != primary:
                return True
            NodeCertificateReceiver.remove()  # its port closes with the trust, as in choose_primary
            NodeSettings.set_pairing("")
            if follows:
                NodeSettings.clear_pinned_primary(former=primary)
                AccountsMigrate.follow_role()
            path.unlink(missing_ok=True)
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
            primary, pem = cls.decode_pairing_pin(comment, member)
            with cls.pin_lock() as path:
                conflict = cls.pairing_conflict(primary, path)
                if conflict is not None:
                    return conflict
                if not persist_pin:
                    return invalid if path.exists() and cls.read_pin(path)[1] != pem else None
                if not cls.keep_pin(path, primary, pem):
                    return invalid
                NodeSettings.set_pairing(uuid.uuid4().hex)
                return None
        except (OSError, ValueError):
            return invalid

    @staticmethod
    def decode_pairing_pin(comment: str, member: str | None) -> tuple[str, bytes]:
        """Decodes and checks that the primary's Admin pin is intended for this member."""
        prefix, primary, target, encoded = comment.split(":", 3)
        if (
            prefix != PIN_COMMENT
            or not NODE_ID.fullmatch(primary)
            or primary == target
            or target != member
        ):
            raise ValueError("Invalid Admin pairing pin.")
        key = serialization.load_der_public_key(base64.b64decode(encoded, validate=True))
        if not isinstance(key, rsa.RSAPublicKey) or key.key_size < KEY_BITS:
            raise ValueError("Invalid Admin pairing key.")
        pem = key.public_bytes(
            serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        return primary, pem

    @classmethod
    def prepare_push(cls, primary: str, public_key: str) -> Callable[[str], str]:
        """Initializes and validates public trust before bootstrap, then binds it to a member.

        Args:
            primary: This primary's id.
            public_key: Its pairing key. The member learns by its tag whose key that is.
        """
        from dreamference.node.node_serve import NodeServe
        from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

        if NodeIdentity.read() != primary or primary != str(uuid.UUID(primary)):
            raise ValueError("Invalid Admin primary id.")
        key = cls._encoded_signer()
        ca = (ModelGateTls.ensure() / CA_CERT).read_bytes()
        if not cls._is_ca(ca):
            raise ValueError("Invalid primary CA.")
        ca_text = ca.decode("ascii")
        tag = NodeServe.key_tag(public_key)

        def payload(member: str) -> str:
            pin = f"{PIN_COMMENT}:{primary}:{member}:{key}"
            return json.dumps({"pin": pin, "ca": ca_text, KEY_TAG: tag}) + "\n"

        return payload

    @staticmethod
    def _is_ca(pem: bytes) -> bool:
        try:
            return current_authority(single_certificate(pem))
        except ValueError:
            return False

    @classmethod
    def push_follow(cls, source: TextIO, *, check_only: bool = False) -> bool:
        """Checks or installs the primary trust delivered over the bootstrap SSH login."""
        try:
            data = json.loads(source.read(REQUEST_LIMIT))
            if not isinstance(data, dict) or not all(
                isinstance(data.get(field), str) for field in ("pin", "ca")
            ):
                return False
            primary, pem = cls.decode_pairing_pin(data["pin"], NodeIdentity.read())
            ca = data["ca"].encode("ascii")
            if primary != str(uuid.UUID(primary)) or not cls._is_ca(ca):
                return False
            tag = str(data[KEY_TAG]) if KEY_TAG in data else ""
            return cls._follow_pushed(primary, pem, ca, tag, check_only=check_only)
        except (OSError, ValueError):
            return False

    @classmethod
    def _follow_pushed(
        cls, primary: str, pem: bytes, ca: bytes, tag: str, *, check_only: bool
    ) -> bool:
        """Does what `push_follow` was asked, and tells the person who pushes what stays to be done.

        Args:
            primary: The id of the primary that pushes.
            pem: Its Admin key.
            ca: Its CA.
            tag: The tag of its pairing key; empty from an earlier primary, which sends none.
            check_only: Only say whether this node may follow it.
        """
        from dreamference.node.node_serve import NodeServe

        with cls.pin_lock() as pin:
            note = cls.pairing_conflict(primary, pin)
            followed = cls._follow_push_trust(primary, pem, ca, tag, pin, check_only=check_only)
            if followed and not check_only:
                note = NodeServe.staying_keys(but=tag)
                sys.stdout.write(f"{PAIRING_PREFIX}{NodeSettings.pairing()}\n")
        if note:
            sys.stdout.write(f"{PAIRING_NOTE_PREFIX}{note}\n")
        return followed

    @staticmethod
    def _name_pushed_key(tag: str, primary: str) -> None:
        """Names the key of the primary that pushes, once this node follows it.

        The former primary's key stays until this one has saved the pairing.

        Raises:
            ValueError: The key is not here any more; the primary could not use the pairing.
        """
        from dreamference.node.node_serve import NodeServe

        if tag and not NodeServe.name_primary(tag, primary):
            sys.stdout.write(f"{PAIRING_NOTE_PREFIX}{PUSHED_KEY_GONE}\n")
            raise ValueError(PUSHED_KEY_GONE)

    @classmethod
    def _follow_push_trust(
        cls, primary: str, pem: bytes, ca: bytes, tag: str, pin: Path, *, check_only: bool
    ) -> bool:
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.accounts.accounts_secondary import AccountsSecondary
        from dreamference.vllm_server.model_gate_tls import ModelGateTls

        if cls.pairing_conflict(primary, pin) or not (
            NodeSettings.primary_unchosen() or NodeSettings.pinned_primary() == primary
        ):
            return False
        ca_path = AccountsSecondary.ca_path(primary)
        previous_ca = ca_path.read_bytes() if ca_path.is_file() else None
        if previous_ca is not None and not same_authority(previous_ca, ca):
            sys.stdout.write(
                f"{PAIRING_NOTE_PREFIX}The authority changed. If you have verified its replacement,"
                f" delete {ca_path} and pair again.\n"
            )
            return False
        if pin.is_file() and cls.read_pin(pin)[1] != pem:
            return False
        if check_only:
            return True

        # The role is committed last. Restore local pins if any step before then fails.
        settings = NodeSettings.path()
        paths = (pin, ca_path, settings)
        before = {path: path.read_bytes() if path.is_file() else None for path in paths}
        try:
            if not cls.keep_pin(pin, primary, pem):
                return False
            cls._keep_pushed_ca(primary, ca_path, previous_ca, ca)
            NodeSettings.set_pinned_primary(primary)
            NodeSettings.set_pairing(uuid.uuid4().hex)
            cls._name_pushed_key(tag, primary)
            AccountsMigrate.follow_role()
        except BaseException:
            for path, contents in before.items():
                if contents is None:
                    path.unlink(missing_ok=True)
                else:
                    ModelGateTls.write_private(path, contents)
            NodeSettings.put_back()
            raise
        return True

    @staticmethod
    def _keep_pushed_ca(primary: str, ca_path: Path, previous_ca: bytes | None, ca: bytes) -> None:
        from dreamference.accounts.accounts_secondary import AccountsSecondary
        from dreamference.vllm_server.model_gate_tls import ModelGateTls

        if previous_ca is None:
            ca_path.parent.mkdir(parents=True, exist_ok=True)
            AccountsSecondary.machine_ca_path(primary).unlink(missing_ok=True)
            AccountsSecondary.name_path(primary).unlink(missing_ok=True)
            ModelGateTls.write_private(ca_path, ca)
        elif previous_ca != ca:
            replace_pin(ca_path, previous_ca, ca)

    @classmethod
    def pairing_conflict(cls, primary: str, path: Path) -> str | None:
        """Names the explicit role change when the accounts role or stored Admin pin conflicts."""
        remedy = (
            f"Run `ragon-admin node primary {primary}` here first, then pair again from that"
            " primary."
        )
        if NodeSettings.auth_primary():
            return f"This node is itself an accounts primary. {remedy}"
        follows = NodeSettings.pinned_primary()
        if follows and follows != primary:
            return f"This node follows {follows}. {remedy}{cls.former_key(follows)}"
        if path.exists():
            bound, _ = cls.read_pin(path)
            if bound and bound != primary:
                return f"This node holds the Admin pin for {bound}. {remedy}{cls.former_key(bound)}"
        return None

    @staticmethod
    def former_key(primary: str) -> str:
        """What becomes of a former primary's SSH key, for the message that says how to leave it."""
        from dreamference.node.node_serve import NodeServe

        tags = [tag for tag, named in NodeServe.paired_keys().items() if named == primary]
        if tags:
            return f" The new pairing removes the SSH key of {primary} ({', '.join(tags)})."
        staying = NodeServe.staying_keys()
        return f" No SSH key here names {primary}. {staying}" if staying else ""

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
