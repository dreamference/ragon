"""Interactive, opt-in pairing requests from an installed secondary."""

import http.client
import ipaddress
import json
import re
import secrets
import ssl
import sys
import time
from collections.abc import Callable
from contextlib import closing
from http import HTTPStatus
from typing import Final

from dreamference.accounts.accounts_secondary import (
    CA_PATH,
    FETCH_TIMEOUT_S,
    INFO_LIMIT,
    INFO_PATH,
    AccountsSecondary,
)
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node.join_transport import (
    ALPHABET,
    CODE_GROUPS,
    GROUP_LEN,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.node_settings import (
    NODE_PAIRING_V2,
    ROLE_PRIMARY,
    ROLE_SECONDARY,
    NodeSettings,
)
from dreamference.node.pairing_requests import PENDING_TTL_S
from dreamference.vllm_server.model_gate_tls import ModelGateTls

DNS_NAME: Final = re.compile(
    r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.?",
    re.IGNORECASE | re.ASCII,
)
CODE_GROUP: Final = rf"[{ALPHABET}]{{{GROUP_LEN}}}"
CODE: Final = re.compile("-".join([CODE_GROUP] * CODE_GROUPS))
POLL_S: Final = 2.0
MAX_HOST_LENGTH: Final = 253
MAX_PORT: Final = 65535
PENDING: Final = "pending"
APPROVED: Final = "approved"
REQUEST_MISSING: Final = "request_missing"
Wire = Callable[[str, str, dict[str, str]], tuple[int, dict[str, object]]]


class SecondaryPairing:
    """Selects a primary and waits for the admin's decision in the terminal."""

    @classmethod
    def run(cls, installer: bool = False) -> int:
        """Runs the request prompt, returning zero on approval or an installer skip."""
        node_id = NodeIdentity.read()
        if problem := cls._unavailable(node_id):
            if not installer:
                sys.stdout.write(problem + "\n")
            return int(not installer)
        assert node_id is not None

        try:
            if installer and input(
                "Request pairing with an existing primary? [y/N] "
            ).strip().lower() not in ("y", "yes"):
                return 0
            choice = cls._choose(NodeAdvertiser.pairing_primaries())
            if choice is None:
                return 0
            call = cls._connect(*choice)
            public_key = NodePairing.ensure_key()
            if not public_key:
                raise OSError("no public key")
        except (EOFError, KeyboardInterrupt):
            sys.stdout.write("\nPairing cancelled.\n")
            return 130
        except (OSError, ValueError, http.client.HTTPException):
            sys.stdout.write(
                "Could not verify the primary or prepare the secondary's pairing key.\n"
            )
            return 1
        return cls._request(call, node_id, public_key)

    @staticmethod
    def _unavailable(node_id: str | None) -> str:
        if not NodeSettings.features()[NODE_PAIRING_V2]:
            return "Node pairing requests are switched off."
        if not node_id or NodeSettings.role() in (ROLE_PRIMARY, ROLE_SECONDARY):
            return "Pairing requires an installed node without a primary or its own accounts."
        if not sys.stdin.isatty() or not sys.stdout.isatty():
            return "Open a terminal to request pairing."
        return ""

    @classmethod
    def _choose(cls, primaries: list[dict[str, str]]) -> tuple[str, int, str | None] | None:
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
                    return advert["address"], int(advert["port"]), advert["node"]
            else:
                address = (
                    choice.removeprefix("[").removesuffix("]")
                    if choice.startswith("[") and choice.endswith("]")
                    else choice
                )
                if cls._valid_address(address):
                    return address, DEFAULT_MODEL_PORT, None
            sys.stdout.write("Choose a listed number or enter a host name or IP address.\n")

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
        with closing(
            http.client.HTTPSConnection(address, port, timeout=FETCH_TIMEOUT_S, context=context)
        ) as connection:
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
    def _connect(cls, address: str, port: int, expected_id: str | None) -> Wire:
        if not cls._valid_address(address) or not 1 <= port <= MAX_PORT:
            raise ValueError("invalid primary address")
        pinned = AccountsSecondary.ca_path(expected_id) if expected_id else None
        if pinned and pinned.is_file():
            pem = pinned.read_bytes()
        else:
            # First contact only reads the public CA. Every identity or request call verifies
            # TLS against that CA. The admin compares the displays before giving approval.
            bootstrap = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            bootstrap.check_hostname = False
            bootstrap.verify_mode = ssl.CERT_NONE
            status, pem = cls._send(address, port, bootstrap, "GET", CA_PATH)
            if status != HTTPStatus.OK:
                raise OSError("primary CA unavailable")

        # Load the same single certificate whose fingerprint is checked below.
        der = ssl.PEM_cert_to_DER_cert(pem.decode("ascii").strip())
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False  # The CA belongs to one node, including at a typed IP.
        context.load_verify_locations(cadata=der)
        fingerprint = ModelGateTls.fingerprint(ssl.DER_cert_to_PEM_cert(der).encode("ascii"))
        status, raw = cls._send(address, port, context, "GET", INFO_PATH)
        info = cls._object(raw)
        node = info.get("node_id")
        if (
            status != HTTPStatus.OK
            or not isinstance(node, str)
            or not NODE_ID.fullmatch(node)
            or (expected_id is not None and node != expected_id)
            or info.get("primary_id") != node
            or info.get("ca_fingerprint_sha256") != fingerprint
        ):
            raise OSError("gate identity does not match the primary")
        existing = AccountsSecondary.ca_path(node)
        if existing.is_file() and ModelGateTls.fingerprint(existing.read_bytes()) != fingerprint:
            raise OSError("primary CA changed")

        def call(method: str, path: str, fields: dict[str, str]) -> tuple[int, dict[str, object]]:
            result, data = cls._send(address, port, context, method, path, fields)
            return result, cls._object(data)

        return call

    @classmethod
    def _request(cls, call: Wire, node_id: str, public_key: str) -> int:
        receipt = {"receipt": secrets.token_hex(32)}
        deadline = time.monotonic() + PENDING_TTL_S
        display = ""
        try:
            status, answer = call(
                "POST",
                PAIRING_REQUESTS_PATH,
                {**receipt, "node_id": node_id, "public_key": public_key},
            )
            if status != HTTPStatus.CREATED:
                sys.stdout.write("The primary refused the pairing request.\n")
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
            display = f"Comparison code: {code} (Ctrl-C to cancel)"
            sys.stdout.write("Waiting for admin approval.\n" + display)
            sys.stdout.flush()
            result = cls._wait(call, receipt, deadline, request_id, code)
        except KeyboardInterrupt:
            result = cls._cancel(call, receipt)
        except (OSError, ValueError, http.client.HTTPException):
            result = (
                "Could not read the pairing request. Any pending request will expire on the primary.",
                1,
            )
        finally:
            if display:
                sys.stdout.write("\r" + " " * len(display) + "\r")
        message, exit_code = result
        sys.stdout.write(message + "\n")
        return exit_code

    @staticmethod
    def _wait(
        call: Wire, receipt: dict[str, str], deadline: float, request_id: str, code: str
    ) -> tuple[str, int]:
        while (remaining := deadline - time.monotonic()) > 0:
            time.sleep(min(POLL_S, remaining))
            try:
                status, answer = call("POST", PAIRING_STATUS_PATH, receipt)
            except (OSError, http.client.HTTPException):
                continue
            error = answer.get("error")
            if (
                status == HTTPStatus.NOT_FOUND
                and isinstance(error, dict)
                and error.get("code") == REQUEST_MISSING
            ):
                break
            if status != HTTPStatus.OK or answer.get("id") != request_id:
                return "The primary refused the pairing request.", 1
            if answer.get("status") == APPROVED:
                return "Pairing request approved.", 0
            if answer.get("status") != PENDING or answer.get("code") != code:
                return "The primary returned an invalid pairing status.", 1
        return "Pairing request expired.", 1

    @staticmethod
    def _cancel(call: Wire, receipt: dict[str, str]) -> tuple[str, int]:
        try:
            status, _ = call("DELETE", PAIRING_REQUESTS_PATH, receipt)
        except (OSError, ValueError, http.client.HTTPException, KeyboardInterrupt):
            return "Stopped waiting. The primary did not confirm cancellation.", 130
        if status == HTTPStatus.OK:
            return "Pairing request cancelled.", 130
        return "Stopped waiting. The primary did not confirm cancellation.", 130
