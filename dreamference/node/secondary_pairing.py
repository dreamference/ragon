"""Interactive, opt-in pairing requests from an installed secondary."""

import http.client
import ipaddress
import json
import os
import re
import secrets
import ssl
import subprocess
import sys
import time
from collections.abc import Mapping
from contextlib import closing, suppress
from http import HTTPStatus
from pathlib import Path
from typing import ClassVar, Final

from cryptography.hazmat.primitives.serialization import Encoding

from dreamference.accounts.accounts_secondary import (
    CA_PATH,
    FETCH_TIMEOUT_S,
    INFO_LIMIT,
    INFO_PATH,
    AccountsSecondary,
)
from dreamference.accounts.accounts_service import AccountsService
from dreamference.config.ports import DEFAULT_MODEL_PORT, DOOR_PORT
from dreamference.node.certificate_identity import (
    current_authority,
    replace_pin,
    same_authority,
    single_certificate,
)
from dreamference.node.cluster_name import ClusterName
from dreamference.node.join_transport import (
    ALPHABET,
    CODE_GROUPS,
    GROUP_LEN,
    PAIRING_COMPLETE_PATH,
    PAIRING_NOT_ADVERTISED,
    PAIRING_PREPARE_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.node_admin_runtime import NodeAdminRuntime
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_service_file import CLUSTER_RECORD
from dreamference.node.node_settings import (
    NODE_PAIRING_V2,
    ROLE_PRIMARY,
    ROLE_SECONDARY,
    UNPAIRED,
    NodeSettings,
)
from dreamference.node.pairing_completion import TERMINAL_REFUSALS, PairingCompletion
from dreamference.node.pairing_requests import PENDING_TTL_S
from dreamference.node.primary_link import PrimaryLink, Wire
from dreamference.node.primary_trust import PrimaryTrust
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord
from dreamference.node.service_key import ServiceKey
from dreamference.node.verified_call import VerifiedCall
from dreamference.vllm_server.model_gate_tls import ModelGateTls

DNS_NAME: Final = re.compile(
    r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.?",
    re.IGNORECASE | re.ASCII,
)
# A name that a DNS server answers: in a domain, not of multicast DNS, and no IPv4 address.
BEYOND_HOME: Final = re.compile(r".+\.(?!local$|[0-9]+$)[^.]+")
CODE_GROUP: Final = rf"[{ALPHABET}]{{{GROUP_LEN}}}"
CODE: Final = re.compile("-".join([CODE_GROUP] * CODE_GROUPS))
POLL_S: Final = 2.0
MAX_HOST_LENGTH: Final = 253
MAX_PORT: Final = 65535
BRACKETED: Final = re.compile(r"\[([^\[\]]+)\](?::([0-9]{1,5}))?")
WITH_PORT: Final = re.compile(r"([^:]+):([0-9]{1,5})")  # an IPv6 address has more colons
PENDING: Final = "pending"
APPROVED: Final = "approved"
REQUEST_MISSING: Final = "request_missing"
CANCELLED: Final = "Pairing request cancelled."
UNREADABLE: Final = (
    "Could not read the pairing request. Any pending request will expire on the primary."
)
# The primary finds this node, logs in to it over SSH and signs its certificate before it answers.
COMPLETE_TIMEOUT_S: Final = 60.0
HOST_KEY_TYPE: Final = "ssh-ed25519"
HOST_KEY_PATH: Final = Path("/etc/ssh/ssh_host_ed25519_key.pub")
KEYSCAN: Final = ("ssh-keyscan", "-T", "5", "-t", "ed25519", "127.0.0.1")
HOST_KEY_FIELDS: Final = 2
NO_SSH_SERVER: Final = (
    "The primary finishes a pairing over SSH, and this machine has no SSH server with an Ed25519 "
    "host key. Install one (`sudo apt install openssh-server`), then try again.\n"
)
OTHER_PRIMARY: Final = (
    "This machine follows another primary ({primary}). Only that one can give it its service key: "
    "choose it, or run `ragon-admin node primary <node id>` first to change."
)
REFUSED: Final = "The primary refused the pairing request."
# The other client says the same (pairing_request.rs, KEY_GONE; a test compares them).
KEY_GONE: Final = (
    "The primary has used this approval, but its SSH key is no longer on this machine. "
    "That request is closed here. To pair again, run `{command}`."
)
# What `node request --installer` answers when this is to be the first machine after all (FRONTDOOR R2).
FIRST_MACHINE: Final = 4
# The words of contracts/install-question.json, which every installer shows (a test compares them).
FOUND: Final = "Primaries on this network:"
NONE_FOUND: Final = (
    "No primary was found on this network. "
    "A first machine is listed once its first account is made."
)
OFFER_FIRST: Final = "Make this the first machine instead? [Y/n] "
NO_ADDRESS: Final = "Choose a listed number or enter a host name or IP address."
# The other client says the same of a primary that it could not verify (pairing_request.rs).
AT_THE_PRIMARY: Final = (
    "On the primary, `ragon-admin node door` shows whether its door is open, and "
    "`ragon-admin node door --install` opens it. Then run `{command}` again."
)
Choice = tuple[str, tuple[int, ...], str | None]  # the address, the ports to ask, the node's id
Opened = tuple[PrimaryLink, tuple[str, int], dict[str, str], str]


class SecondaryPairing:
    """Selects a primary, waits for the admin's decision and finishes the pairing."""

    command: ClassVar[str] = "ragon-admin node request"  # what a stopped user runs again
    refused: ClassVar[str] = REFUSED

    @classmethod
    def _again(cls) -> str:
        return f"run `{cls.command}` again to finish it."

    @classmethod
    def run(cls, installer: bool = False, address: str | None = None) -> int:
        """Runs the request prompt, returning zero only once this node is a member.

        Args:
            installer: The installer runs it, after the answer "Add to my cluster". With no primary
                found it offers to make this the first machine, and returns `FIRST_MACHINE` for yes.
            address: The primary's host name or address; asked for when None.
        """
        node_id = NodeIdentity.read()
        record = SecondaryPairingRecord.read(node_id)
        if problem := cls._unavailable(node_id, record):
            sys.stdout.write(problem + "\n")
            return 1
        assert node_id is not None

        if record is not None and (finished := cls._resume(record)) is not None:
            return finished
        try:
            opened = cls._open(node_id, installer, address)
        except (EOFError, KeyboardInterrupt):
            sys.stdout.write("\nPairing cancelled.\n")
            return 130
        except (OSError, ValueError) as error:
            return cls._say(
                (f"Could not prepare this machine's pairing key: {cls._reason(error)}.", 1)
            )
        return opened if isinstance(opened, int) else cls._request(*opened)

    @classmethod
    def _open(cls, node_id: str, installer: bool, address: str | None) -> int | Opened:
        """Asks for the primary and checks both ends; an exit code when there is nothing to send."""
        primaries = [] if address else NodeAdvertiser.pairing_primaries()
        if installer and not address and not primaries:
            sys.stdout.write(NONE_FOUND + "\n")
            if input(OFFER_FIRST).strip().lower() in ("", "y", "yes"):
                # Keep the answer distinguishable from a join stopped before `node wait`.
                NodeSettings.write_value(UNPAIRED, False)
                return FIRST_MACHINE
        host_key = cls._host_key()
        if host_key is None:
            sys.stdout.write(NO_SSH_SERVER)
            return 1
        choice = cls._typed(address) if address else cls._choose(primaries)
        if choice is None:
            return cls._say((NO_ADDRESS, 1)) if address else int(installer)
        reached = cls._reach(*choice)
        if reached is None:
            return 1
        link, port = reached
        pinned = NodeSettings.pinned_primary()
        if pinned and link.node != pinned:
            return cls._say((OTHER_PRIMARY.format(primary=pinned), 1))
        public_key = NodePairing.ensure_key()
        if not public_key:
            raise OSError("there is no public key")
        identity = {"node_id": node_id, "public_key": public_key}
        return link, (choice[0], port), identity, host_key

    @classmethod
    def _reach(
        cls, address: str, ports: tuple[int, ...], expected_id: str | None
    ) -> tuple[PrimaryLink, int] | None:
        """Verifies the primary at the first of `ports` where it can be; says why when at none.

        Each port has to pass the whole check by itself, so a failed one makes no other weaker.
        """
        causes = []
        for port in dict.fromkeys(ports):
            try:
                return cls._connect(address, port, expected_id), port
            except (OSError, ValueError, http.client.HTTPException) as error:
                door = " (its door)" if port == DOOR_PORT else ""
                causes.append(f"  port {port}{door}: {cls._reason(error)}\n")
        sys.stdout.write(f"Could not verify the primary at {address}.\n" + "".join(causes))
        sys.stdout.write(AT_THE_PRIMARY.format(command=cls.command) + "\n")
        return None

    @staticmethod
    def _reason(error: Exception) -> str:
        """What went wrong, on one line without control characters: it may quote the network."""
        text = getattr(error, "strerror", None) or str(error)
        return "".join(char for char in text if char.isprintable()) or type(error).__name__

    @classmethod
    def _unavailable(cls, node_id: str | None, record: SecondaryPairingRecord | None) -> str:
        if not NodeSettings.features()[NODE_PAIRING_V2]:
            return "Node pairing requests are switched off."
        # Stopped after the last step but one: this node follows the primary of its open request.
        pinned = NodeSettings.pinned_primary()
        finishing = record is not None and pinned == record.primary_id
        # Its primary reserved its account (`node migrate`): the approval brings the service key.
        keyless = record is None and pinned is not None and ServiceKey.read() is None
        if not node_id or (
            NodeSettings.role() in (ROLE_PRIMARY, ROLE_SECONDARY) and not (finishing or keyless)
        ):
            return "Pairing requires an installed node without a primary or its own accounts."
        if not sys.stdin.isatty() or not sys.stdout.isatty():
            return "Open a terminal to request pairing."
        return ""

    @staticmethod
    def _host_key() -> str | None:
        """The Ed25519 key this machine's SSH server shows, or the one it is configured with."""
        try:
            scan = subprocess.run(KEYSCAN, capture_output=True, text=True, check=False).stdout
        except OSError:
            scan = ""
        shown = [line.partition(" ")[2] for line in scan.splitlines()]
        with suppress(OSError, ValueError):
            shown.append(HOST_KEY_PATH.read_text(encoding="utf-8"))
        for line in shown:
            parts = line.split()
            if len(parts) >= HOST_KEY_FIELDS and parts[0] == HOST_KEY_TYPE:
                return " ".join(parts[:HOST_KEY_FIELDS])
        return None

    @staticmethod
    def _account() -> str:
        """The account whose authorized keys the pairing writes, whatever the environment says."""
        import pwd  # Not on Windows, which reads this module in the tests only.

        return pwd.getpwuid(os.getuid()).pw_name

    @staticmethod
    def _overlay_name(node_id: str) -> str:
        """The name under which a primary on another network reaches this node, if it has one."""
        from dreamference.remote.remote_settings import RemoteSettings

        record = RemoteSettings.read_or_log("The primary is told no overlay name of this node.")
        return RemoteSettings.held_overlay_name(node_id, record) or ""

    @classmethod
    def _choose(cls, primaries: list[dict[str, str]]) -> Choice | None:
        if primaries:
            sys.stdout.write(FOUND + "\n")
        for index, advert in enumerate(primaries, 1):
            # Service names are network data. Do not allow terminal control characters.
            label = "".join(char for char in NodeBrowser.title(advert) if char.isprintable())
            address = "".join(char for char in advert["address"] if char.isprintable())
            sys.stdout.write(f"  {index}. {label} ({address})\n")
        while True:
            choice = input(
                "Choose a primary by number or enter its domain, address or overlay name (Enter to cancel): "
            ).strip()
            if not choice:
                return None
            if re.fullmatch(r"[0-9]{1,6}", choice):
                index = int(choice)
                if 1 <= index <= len(primaries):
                    advert = primaries[index - 1]
                    return advert["address"], (DOOR_PORT, int(advert["port"])), advert["node"]
            elif typed := cls._typed(choice):
                return typed
            sys.stdout.write(NO_ADDRESS + "\n")

    @classmethod
    def _typed(cls, text: str) -> Choice | None:
        """Reads a typed address: with a port it is asked there only, else at the door first.

        A primary without a door, one before 0.9.12, answers at the model port.
        """
        found = BRACKETED.fullmatch(text) or WITH_PORT.fullmatch(text)
        address, port = found.groups() if found else (text, None)
        if not cls._valid_address(address) or (port and not 1 <= int(port) <= MAX_PORT):
            return None
        return address, (int(port),) if port else (DOOR_PORT, DEFAULT_MODEL_PORT), None

    @staticmethod
    def _valid_address(address: str) -> bool:
        if len(address) > MAX_HOST_LENGTH or not address.isascii() or not address.isprintable():
            return False
        host, separator, scope = address.partition("%")
        try:
            parsed = ipaddress.ip_address(host)
        except ValueError:
            return DNS_NAME.fullmatch(address) is not None
        return not separator or (
            isinstance(parsed, ipaddress.IPv6Address)
            and re.fullmatch(r"[a-zA-Z0-9_.-]+", scope) is not None
        )

    @staticmethod
    def _send(
        address: str,
        port: int,
        context: ssl.SSLContext,
        method: str,
        path: str,
        fields: dict[str, str] | None = None,
    ) -> tuple[int, bytes]:
        # A direct connection follows no redirects and ignores proxy environment variables.
        timeout = COMPLETE_TIMEOUT_S if path == PAIRING_COMPLETE_PATH else FETCH_TIMEOUT_S
        with closing(
            http.client.HTTPSConnection(address, port, timeout=timeout, context=context)
        ) as connection:
            connection.connect()
            if isinstance(context, PrimaryTrust):
                context.check(connection.sock)
            body = json.dumps(fields).encode() if fields is not None else None
            connection.request(
                method, path, body=body, headers={"Content-Type": "application/json"}
            )
            with connection.getresponse() as response:
                raw = response.read(INFO_LIMIT + 1)
                if len(raw) > INFO_LIMIT:
                    raise OSError("oversize pairing response")
                return response.status, raw

    @staticmethod
    def _object(raw: bytes) -> dict[str, object]:
        decoded = json.loads(raw)
        if not isinstance(decoded, dict):
            raise ValueError("invalid pairing response")
        return decoded

    @classmethod
    def _connect(
        cls, address: str, port: int, expected_id: str | None, expected_ca: str | None = None
    ) -> PrimaryLink:
        if not cls._valid_address(address) or not 1 <= port <= MAX_PORT:
            raise ValueError("invalid primary address")
        pinned = AccountsSecondary.ca_path(expected_id) if expected_id else None
        held = pinned.read_bytes() if pinned and pinned.is_file() else None
        verified = None
        if held is not None and current_authority(single_certificate(held)):
            # Only the public CA may be read before verifying the successor.
            with suppress(ssl.SSLCertVerificationError):
                verified = cls._read_primary(address, port, expected_id, expected_ca, held)
        if verified is None:
            shown = cls._shown_ca(address, port)
            if held is not None and not same_authority(held, shown):
                assert pinned is not None
                raise OSError(cls._other_ca(pinned))
            verified = cls._read_primary(address, port, expected_id, expected_ca, shown)
        if verified is None:
            raise OSError("gate identity does not match the primary")
        node, fingerprint, context, authority = verified
        cls._refresh_pin(node, held, authority, pending=expected_ca is not None)

        def call(method: str, path: str, fields: dict[str, str]) -> tuple[int, dict[str, object]]:
            result, data = cls._send(address, port, context, method, path, fields or None)
            return result, cls._object(data)

        return PrimaryLink(node, fingerprint, VerifiedCall(call, authority))

    @classmethod
    def _refresh_pin(
        cls, node: str, held: bytes | None, authority: bytes, *, pending: bool
    ) -> None:
        existing = AccountsSecondary.ca_path(node)
        with NodeAdminRuntime.pin_lock():
            if not existing.is_file():
                if held is not None:
                    raise OSError(
                        "the saved authority was removed during the connection; try again"
                    )
                return
            current = existing.read_bytes()
            if not same_authority(current, authority):
                raise OSError(cls._other_ca(existing))
            if pending or current == authority:
                return
            if held is not None and current != held:
                raise OSError("the saved authority changed during the connection; try again")
            replace_pin(existing, current, authority)

    @classmethod
    def _read_primary(
        cls, address: str, port: int, expected_id: str | None, expected_ca: str | None, pem: bytes
    ) -> tuple[str, str, PrimaryTrust, bytes] | None:
        cert = single_certificate(pem)
        if not current_authority(cert):
            raise OSError("the primary's authority is outside its validity dates or is not a CA")
        context = PrimaryTrust(cert.public_bytes(Encoding.DER), port == DOOR_PORT, expected_id)
        authority = cert.public_bytes(Encoding.PEM)
        fingerprint = ModelGateTls.fingerprint(authority)
        if expected_ca is not None and fingerprint != expected_ca:
            raise OSError("primary CA changed since the request")
        status, raw = cls._send(address, port, context, "GET", INFO_PATH)
        if status != HTTPStatus.OK:
            raise OSError(f"it did not say which node it is (status {status})")
        info = cls._object(raw)
        node = info.get("node_id")
        if (
            not isinstance(node, str)
            or not NODE_ID.fullmatch(node)
            or (expected_id is not None and node != expected_id)
            or info.get("primary_id") != node
        ):
            raise OSError("gate identity does not match the primary")
        context.belongs_to(node)
        if info.get("ca_fingerprint_sha256") != fingerprint:
            if expected_ca is not None:
                raise OSError("primary CA changed since the request")
            return None
        return node, fingerprint, context, authority

    @classmethod
    def _shown_ca(cls, address: str, port: int) -> bytes:
        """The public CA a primary shows at first contact, which reads nothing else.

        Every identity or request call verifies TLS against that CA. The admin compares the
        displays before giving approval.
        """
        bootstrap = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        bootstrap.check_hostname = False
        bootstrap.verify_mode = ssl.CERT_NONE
        status, pem = cls._send(address, port, bootstrap, "GET", CA_PATH)
        if status != HTTPStatus.OK:
            raise OSError(f"it showed no certificate authority (status {status})")
        return pem

    @staticmethod
    def _other_ca(kept: Path) -> str:
        """The door shows the cluster's authority, the model port the machine's own (R35)."""
        return (
            "its certificate is not from the authority this machine remembers for it. If you are "
            f"sure that it is the right primary, delete {kept} and try again"
        )

    @classmethod
    def _request(
        cls,
        link: PrimaryLink,
        reached: tuple[str, int],
        identity: dict[str, str],
        host_key: str,
    ) -> int:
        receipt = secrets.token_hex(32)
        try:
            status, answer = link.call(
                "POST", PAIRING_REQUESTS_PATH, {"receipt": receipt, **identity}
            )
            if status != HTTPStatus.CREATED:
                reasons: dict[int, str] = {
                    HTTPStatus.NOT_FOUND: " Request pairing is off on the primary.",
                    HTTPStatus.CONFLICT: " An earlier request is still open for up to ten minutes.",
                    HTTPStatus.TOO_MANY_REQUESTS: " Five requests already wait on the primary.",
                }
                sys.stdout.write(cls.refused + reasons.get(status, "") + "\n")
                return 1
            code = answer.get("code")
            request_id = answer.get("id")
            if (
                answer.get("status") != PENDING
                or not isinstance(request_id, str)
                or not isinstance(code, str)
                or not CODE.fullmatch(code)
            ):
                raise ValueError("invalid pending pairing response")
            record = SecondaryPairingRecord(
                address=reached[0],
                port=reached[1],
                primary_id=link.node,
                ca_fingerprint=link.ca_fingerprint,
                request_id=request_id,
                receipt=receipt,
                host_key=host_key,
                ssh_user=cls._account(),
                overlay_name=cls._overlay_name(identity["node_id"]),
                followed_before=NodeSettings.pinned_primary() == link.node,
                **identity,
            )
            # Before the wait: a closed terminal does not lose an approval that comes later.
            record.save()
        except KeyboardInterrupt:
            return cls._say(cls._cancel(link.call, {"receipt": receipt}))
        except (OSError, ValueError, http.client.HTTPException):
            return cls._say((UNREADABLE, 1))
        return cls._decide(link.call, record, code)

    @staticmethod
    def _say(result: tuple[str, int]) -> int:
        sys.stdout.write(result[0] + "\n")
        return result[1]

    @classmethod
    def _decide(cls, call: Wire, record: SecondaryPairingRecord, code: str) -> int:
        """Shows the code until the admin decides, then finishes an approved pairing."""
        receipt = {"receipt": record.receipt}
        display = f"Comparison code: {code} (Ctrl-C to cancel)"
        sys.stdout.write("Waiting for admin approval.\n" + display)
        sys.stdout.flush()
        try:
            message, exit_code, closed = cls._wait(call, record, code)
        except KeyboardInterrupt:
            message, exit_code = cls._cancel(call, receipt)
            closed = message == CANCELLED
        except (OSError, ValueError, http.client.HTTPException):
            message, exit_code, closed = UNREADABLE, 1, False
        finally:
            sys.stdout.write("\r" + " " * len(display) + "\r")
        cls._say((message, exit_code))
        if exit_code == 0:
            return cls._finish(call, record)
        if closed:
            SecondaryPairingRecord.clear()
        return exit_code

    @classmethod
    def _resume(cls, record: SecondaryPairingRecord) -> int | None:
        """Goes on with this node's open request; None when it is over and a new one may start."""
        sys.stdout.write(f"Continuing the pairing request sent to {record.address}.\n")
        try:
            call = cls._connect(
                record.address, record.port, record.primary_id, record.ca_fingerprint
            ).call
            status, answer = call("POST", PAIRING_STATUS_PATH, {"receipt": record.receipt})
        except KeyboardInterrupt:
            return cls._say(("\nStopped. The request stays open: " + cls._again(), 130))
        except (OSError, ValueError, http.client.HTTPException) as error:
            message = (
                f"The primary did not answer as before (port {record.port}: "
                f"{cls._reason(error)}). When it is back, " + cls._again() + " To start "
                f"over instead, delete {SecondaryPairingRecord.path()}."
            )
            return cls._say((message, 1))
        if cls._missing(status, answer):
            return cls._over(call, record)
        return cls._go_on(call, record, status, answer)

    @classmethod
    def _over(cls, call: Wire, record: SecondaryPairingRecord) -> int | None:
        """The primary keeps the request no longer: this node joined earlier, or it expired."""
        if NodeSettings.pinned_primary() == record.primary_id and not (
            # It followed this primary before it asked, and goes on to: only the key is an answer.
            record.followed_before
            and not (ServiceKey.read() and NodeServe.lets_in(record.primary_id))
        ):
            try:
                left = NodeAdminRuntime.unfollow_without_key(
                    record.primary_id, lambda: not NodeServe.lets_in(record.primary_id)
                )
            except (OSError, ValueError) as error:
                return cls._say((cls._not_finished(error), 1))
            if not left:
                try:
                    cls._keep_accounts_trust(call, record)
                except OSError as error:
                    return cls._say((cls._accounts_trust_not_kept(error), 1))
                SecondaryPairingRecord.clear()
                return cls._say((cls._joined(record), 0))
        # Refused now, which also takes back a key that an earlier attempt staged here.
        cls._finish(call, record, quiet=True)
        SecondaryPairingRecord.clear()
        sys.stdout.write("That request expired.\n")
        return None

    @classmethod
    def _go_on(
        cls, call: Wire, record: SecondaryPairingRecord, status: int, answer: dict[str, object]
    ) -> int:
        code = answer.get("code")
        if status == HTTPStatus.OK and answer.get("id") == record.request_id:
            if answer.get("status") == APPROVED:
                return cls._finish(call, record)
            if isinstance(code, str) and CODE.fullmatch(code):
                return cls._decide(call, record, code)
        if status >= HTTPStatus.INTERNAL_SERVER_ERROR:
            return cls._say(
                (f"The primary is not ready (status {status}). Please " + cls._again(), 1)
            )
        SecondaryPairingRecord.clear()
        return cls._say((cls.refused, 1))

    @staticmethod
    def _joined(record: SecondaryPairingRecord) -> str:
        return f"This machine is now a member. Its primary is {record.address}."

    @classmethod
    def _finish(cls, call: Wire, record: SecondaryPairingRecord, *, quiet: bool = False) -> int:
        """Makes this node a member of the primary that approved it, or says what is missing."""
        answered: list[tuple[str, int]] = []
        reason: object = None

        def post(path: str, fields: Mapping[str, str]) -> tuple[int, Mapping[str, object]]:
            nonlocal reason
            status, answer = call("POST", path, dict(fields))
            answered.append((path, status))
            reason = answer.get("reason")
            return status, answer

        completion = PairingCompletion(record.primary_id, post)
        try:
            joined = completion.complete(
                request_id=record.request_id,
                receipt=record.receipt,
                public_key=record.public_key,
                host_key=record.host_key,
                ssh_user=record.ssh_user,
                overlay_name=record.overlay_name or None,
            )
            if joined:
                result = cls._joined(record), 0
            elif completion.key_gone:
                result = KEY_GONE.format(command=cls.command), 1
            else:
                result = cls._unfinished(answered, record, reason), 1
            if joined:
                with suppress(OSError):  # The membership stands without the name.
                    cls._remember_cluster(call, record.primary_id)
                try:
                    cls._keep_accounts_trust(call, record)
                except OSError as error:
                    result = cls._accounts_trust_not_kept(error), 1
        except KeyboardInterrupt:
            result = ("\nStopped. The approval stands: " + cls._again(), 130)
        except (OSError, ValueError, http.client.HTTPException) as error:
            result = cls._not_finished(error), 1
        if (
            result[1] == 0
            or completion.key_gone
            or (answered and answered[-1][1] in TERMINAL_REFUSALS)
        ):
            SecondaryPairingRecord.clear()
        return result[1] if quiet else cls._say(result)

    @classmethod
    def _not_finished(cls, error: Exception) -> str:
        return f"The pairing is not finished ({cls._printable(error)}). Please " + cls._again()

    @classmethod
    def _accounts_trust_not_kept(cls, error: OSError) -> str:
        return (
            "This machine is now a member, but its primary's accounts settings could not be saved "
            f"({cls._printable(error)}). Please " + cls._again()
        )

    @staticmethod
    def _printable(error: Exception) -> str:
        reason = "".join(char for char in str(error) if char.isprintable())
        return reason or type(error).__name__

    @classmethod
    def _unfinished(
        cls, answered: list[tuple[str, int]], record: SecondaryPairingRecord, reason: object
    ) -> str:
        """Names what failed and how to go on, from the last answer of the primary."""
        if not answered:  # PairingCompletion asked nothing: the obstacle is on this machine
            return (
                "This machine cannot join that primary: it already has another one, or its own "
                "key cannot be read. Check `ragon-admin node status`; then " + cls._again()
            )
        path, status = answered[-1]
        if status in TERMINAL_REFUSALS:
            return (
                "The primary no longer accepts this approval; it is valid for ten minutes. Run "
                f"`{cls.command}` again to send a new request."
            )
        if status == HTTPStatus.CONFLICT and path == PAIRING_PREPARE_PATH:
            return (
                "The primary still lists this machine from an earlier pairing. On the primary, run "
                f"`ragon-admin node remove {record.node_id} --local-only`; then, here, "
                + cls._again()
            )
        if status == HTTPStatus.CONFLICT:
            cause = (
                "The primary does not find this machine on its network, so it did not try SSH. "
                "Check that Ragon's node service runs here, that this node was not set up with "
                "--no-advertise, and that both machines are on one network that passes multicast "
                "(mDNS); then "
                if reason == PAIRING_NOT_ADVERTISED
                else "The primary could not log in to this machine over SSH. Check that the SSH "
                "server runs here on port 22 and that the primary's network reaches it; then "
            )
            return cause + cls._again()
        if status == HTTPStatus.OK:
            return (
                "The primary accepted this machine, but its key or its settings could not be stored "
                "here. Check that ~/.ssh and ~/.config/dreamference can be written; then "
                + cls._again()
            )
        return f"The primary could not finish the pairing (status {status}). Please " + cls._again()

    @classmethod
    def _keep_accounts_trust(cls, call: Wire, record: SecondaryPairingRecord) -> None:
        """Pins the approved accounts authority and keeps an eligible DNS name with it.

        An IP address or a local name may change and is resolved through discovery. Another
        authority already pinned here stays in place.

        Raises:
            OSError: The authority, name or accounts service settings could not be saved.
        """
        name = record.address.rstrip(".").lower()
        authority = call.authority if isinstance(call, VerifiedCall) else b""
        if not cls._approved(authority, record):
            return
        pin = AccountsSecondary.ca_path(record.primary_id)
        name_file = AccountsSecondary.name_path(record.primary_id)
        # The model port: a connection goes on to the door by itself while that one is closed.
        port = DEFAULT_MODEL_PORT if record.port == DOOR_PORT else record.port
        with NodeAdminRuntime.pin_lock():
            if NodeSettings.pinned_primary() != record.primary_id:
                return
            if not pin.is_file():
                pin.parent.mkdir(parents=True, exist_ok=True)
                AccountsSecondary.machine_ca_path(record.primary_id).unlink(missing_ok=True)
                name_file.unlink(missing_ok=True)
                ModelGateTls.write_private(pin, authority)
            elif not cls._approved(pin.read_bytes(), record):
                return
            if DNS_NAME.fullmatch(name) and BEYOND_HOME.fullmatch(name):
                ModelGateTls.write_private(
                    name_file, AccountsSecondary.gate_url(name, port).encode("ascii")
                )
            AccountsService.follow_role()

    @staticmethod
    def _approved(pem: bytes, record: SecondaryPairingRecord) -> bool:
        """Whether this is the authority that was approved with the request."""
        try:
            der = ssl.PEM_cert_to_DER_cert(pem.decode("ascii").strip())
        except ValueError:
            return False
        authority = ssl.DER_cert_to_PEM_cert(der).encode("ascii")
        return ModelGateTls.fingerprint(authority) == record.ca_fingerprint

    @staticmethod
    def _remember_cluster(call: Wire, primary_id: str) -> None:
        """Keeps the name of the cluster just joined.

        The primary tells it over the verified connection. One of an earlier release does not; its
        name is then the one it advertises on this network.
        """
        with suppress(OSError, ValueError, http.client.HTTPException):
            status, info = call("GET", INFO_PATH, {})
            if status == HTTPStatus.OK and info.get("node_id") == primary_id:
                ClusterName.remember(info.get(CLUSTER_RECORD))
                if ClusterName.remembered():
                    return
        for advert in NodeAdvertiser.pairing_primaries():
            if advert["node"] == primary_id:
                ClusterName.remember(advert.get(CLUSTER_RECORD))
                return
        ClusterName.remember(None)

    @staticmethod
    def _missing(status: int, answer: dict[str, object]) -> bool:
        error = answer.get("error")
        return (
            status == HTTPStatus.NOT_FOUND
            and isinstance(error, dict)
            and error.get("code") == REQUEST_MISSING
        )

    @classmethod
    def _wait(cls, call: Wire, record: SecondaryPairingRecord, code: str) -> tuple[str, int, bool]:
        """Polls until the admin decides: the message, the exit code, whether the request is over."""
        deadline = time.monotonic() + PENDING_TTL_S
        while (remaining := deadline - time.monotonic()) > 0:
            time.sleep(min(POLL_S, remaining))
            try:
                status, answer = call("POST", PAIRING_STATUS_PATH, {"receipt": record.receipt})
            except (OSError, http.client.HTTPException):
                continue
            if status >= HTTPStatus.INTERNAL_SERVER_ERROR:
                continue
            if cls._missing(status, answer):
                break
            if status != HTTPStatus.OK or answer.get("id") != record.request_id:
                return cls.refused, 1, True
            if answer.get("status") == APPROVED:
                return "Pairing request approved.", 0, False
            if answer.get("status") != PENDING or answer.get("code") != code:
                return "The primary returned an invalid pairing status.", 1, True
        return "Pairing request expired.", 1, True

    @staticmethod
    def _cancel(call: Wire, receipt: dict[str, str]) -> tuple[str, int]:
        try:
            status, _ = call("DELETE", PAIRING_REQUESTS_PATH, receipt)
        except (OSError, ValueError, http.client.HTTPException, KeyboardInterrupt):
            return "Stopped waiting. The primary did not confirm cancellation.", 130
        if status == HTTPStatus.OK:
            return CANCELLED, 130
        return "Stopped waiting. The primary did not confirm cancellation.", 130
