"""Primary CLI client for pending node pairing requests."""

import json
import os
import re
import sys
from http import HTTPStatus
from http.client import HTTPException
from pathlib import Path
from tempfile import NamedTemporaryFile
from typing import Final

from dreamference.node.join_transport import (
    ALPHABET,
    CODE_GROUPS,
    GROUP_LEN,
    PAIRING_APPROVE_PATH,
    PAIRING_REQUESTS_PATH,
)
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID
from dreamference.node.node_settings import NODE_PAIRING_V2, ROLE_PRIMARY, NodeSettings
from dreamference.node.pairing_requests import REQUEST_ID
from dreamference.node.primary_sign_in import PrimarySignIn
from dreamference.node.proven_local_primary import ProvenLocalPrimary
from dreamference.node.service_key import set_windows_acl

TIMEOUT_S: Final[int] = 10
MAX_RESPONSE: Final[int] = 8192
AUTH_REFUSED: Final[tuple[HTTPStatus, ...]] = (HTTPStatus.UNAUTHORIZED, HTTPStatus.FORBIDDEN)
APPROVED: Final[str] = "approved"
TOKEN_FIELDS: Final[tuple[str, ...]] = ("access_token", "id_token", "refresh_token")
TOKEN_PATTERN: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9._-]+")
CODE_PATTERN: Final[re.Pattern[str]] = re.compile(
    "-".join([rf"[{ALPHABET}]{{{GROUP_LEN}}}"] * CODE_GROUPS)
)


class NodePairingAdmin:
    """Uses the primary's existing human session to show and approve requests."""

    @classmethod
    def run(cls, request_id: str | None) -> int:
        """List requests or approve the explicitly selected request.

        Args:
            request_id: The request ID copied from the list after comparing codes.

        Returns:
            The CLI exit status.
        """
        refusal = cls._refusal(request_id)
        if refusal is not None:
            return cls._refuse(refusal)
        primary_id = NodeIdentity.read()
        home = Path(os.environ.get("CODEX_HOME") or "~/.ragon").expanduser()
        if primary_id is None or not home.is_dir():
            return cls._refuse("Sign in to this primary with `ragon login` as an admin.")
        auth_file = home / "auth.json"
        try:
            with PrimarySignIn.lock(auth_file):
                binding = PrimarySignIn.read(home / "primary.json")
                tokens = PrimarySignIn.tokens(PrimarySignIn.read(auth_file), binding, primary_id)
            token = cls._valid_token(tokens.get("access_token"))
            authority = binding.get("authority_sha256")
            if token is None or not isinstance(authority, str):
                return cls._refuse("Sign in to this primary with `ragon login` as an admin.")
            peer = ProvenLocalPrimary(primary_id, authority, timeout=TIMEOUT_S)
            status, answer = cls._request(peer, token, request_id)
            if status in AUTH_REFUSED and cls._valid_token(tokens.get("refresh_token")) is not None:
                renewed = cls._refresh_access_token(auth_file, primary_id, binding, token, peer)
                if renewed is not None:
                    status, answer = cls._request(peer, renewed, request_id)
        except (OSError, HTTPException, ValueError) as error:
            locked = isinstance(error, BlockingIOError)
            return cls._refuse(
                str(error) if locked else "Could not read the local accounts service response."
            )
        return cls._handle_response(status, answer, request_id)

    @staticmethod
    def _refusal(request_id: str | None) -> str | None:
        """Why this run cannot approve a node at all; None when it can be tried."""
        if os.environ.get("RAGON_API_KEY", "").strip():
            return (
                "RAGON_API_KEY signs this run in, and a node is approved by an admin's own "
                "sign-in. Unset it and run the command again."
            )
        if not NodeSettings.features()[NODE_PAIRING_V2] or NodeSettings.role() != ROLE_PRIMARY:
            return "Node pairing approval requires an opted-in primary."
        if request_id is not None and not REQUEST_ID.fullmatch(request_id):
            return "Use a request ID from `ragon-admin node approve`."
        return None

    @classmethod
    def _handle_response(
        cls, status: int, answer: dict[str, object], request_id: str | None
    ) -> int:
        if status in AUTH_REFUSED:
            return cls._refuse("A signed-in admin session on this primary is required.")
        if status == HTTPStatus.NOT_FOUND and request_id is not None:
            return cls._refuse("Pairing request is unavailable, expired, or already approved.")
        if status != HTTPStatus.OK:
            return cls._refuse("The local accounts service refused the pairing command.")
        if request_id is None:
            return cls._show_requests(answer)
        if answer.get("id") != request_id or answer.get("status") != APPROVED:
            return cls._refuse("The local accounts service did not confirm the approval.")
        sys.stdout.write(f"✅ Pairing request {request_id} approved.\n")
        return 0

    @staticmethod
    def _valid_token(token: object) -> str | None:
        return token if isinstance(token, str) and TOKEN_PATTERN.fullmatch(token) else None

    @classmethod
    def _refresh_access_token(
        cls,
        auth_file: Path,
        primary_id: str,
        binding: dict[str, object],
        rejected: str,
        peer: ProvenLocalPrimary,
    ) -> str | None:
        with PrimarySignIn.lock(auth_file):
            if PrimarySignIn.read(auth_file.with_name("primary.json")) != binding:
                return None
            document = PrimarySignIn.read(auth_file)
            tokens = PrimarySignIn.tokens(document, binding, primary_id)
            if tokens.get("access_token") != rejected:
                # Another process renewed it since this one read the file.
                return cls._valid_token(tokens.get("access_token"))
            refresh = cls._valid_token(tokens.get("refresh_token"))
            if refresh is None:
                return None
            status, answer = peer.exchange(
                "/oauth/token",
                {"grant_type": "refresh_token", "refresh_token": refresh},
                {},
                MAX_RESPONSE,
            )
            updated = {key: cls._valid_token(answer.get(key)) for key in TOKEN_FIELDS}
            if (
                status != HTTPStatus.OK
                or None in updated.values()
                or PrimarySignIn.subject(answer, primary_id)
                != PrimarySignIn.subject(tokens, primary_id)
            ):
                return None
            tokens.update(updated)
            cls._write_auth(auth_file, document)
            return updated["access_token"]

    @staticmethod
    def _write_auth(auth_file: Path, document: dict[str, object]) -> None:
        # Stage a private file alongside auth.json so replace is atomic.
        temp_path = None
        try:
            with NamedTemporaryFile(
                mode="w", encoding="utf-8", dir=auth_file.parent, delete=False
            ) as staged:
                temp_path = Path(staged.name)
                set_windows_acl(temp_path)
                json.dump(document, staged, indent=2)
                staged.write("\n")
                staged.flush()
                os.fsync(staged.fileno())
            temp_path.replace(auth_file)
        finally:
            if temp_path is not None:
                temp_path.unlink(missing_ok=True)

    @staticmethod
    def _request(
        peer: ProvenLocalPrimary, token: str, request_id: str | None
    ) -> tuple[int, dict[str, object]]:
        headers = {"Authorization": f"Bearer {token}"}
        if request_id is None:
            return peer.exchange(PAIRING_REQUESTS_PATH, None, headers, MAX_RESPONSE)
        return peer.exchange(PAIRING_APPROVE_PATH, {"id": request_id}, headers, MAX_RESPONSE)

    @classmethod
    def _show_requests(cls, answer: dict[str, object]) -> int:
        requests = answer.get("requests")
        if not isinstance(requests, list):
            return cls._refuse("The local accounts service returned an invalid request list.")
        if not requests:
            sys.stdout.write("No pending node pairing requests.\n")
            return 0
        for request in requests:
            if not isinstance(request, dict):
                return cls._refuse("The local accounts service returned an invalid request.")
            fields = (
                (request.get("id"), REQUEST_ID),
                (request.get("node_id"), NODE_ID),
                (request.get("code"), CODE_PATTERN),
            )
            if not all(
                isinstance(value, str) and pattern.fullmatch(value) for value, pattern in fields
            ):
                return cls._refuse("The local accounts service returned an invalid request.")
            sys.stdout.write(f"{request['id']}  {request['node_id']}  {request['code']}\n")
        sys.stdout.write(
            "Compare the code on both nodes, then run `ragon-admin node approve REQUEST_ID`.\n"
        )
        if answer.get("overflow") is True:
            sys.stdout.write(
                "The queue is full, so at least one node was turned away. "
                "It can ask again after a request is approved or expires.\n"
            )
        return 0

    @staticmethod
    def _refuse(message: str) -> int:
        sys.stderr.write(f"❌ {message}\n")
        return 1
