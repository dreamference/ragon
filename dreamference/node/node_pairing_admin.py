"""Primary CLI client for pending node pairing requests."""

import json
import os
import re
import sys
from contextlib import closing
from http import HTTPStatus
from http.client import HTTPConnection, HTTPException
from pathlib import Path
from typing import Final

from dreamference.config.ports import ACCOUNTS_PORT
from dreamference.node.join_transport import (
    ALPHABET,
    CODE_GROUPS,
    GROUP_LEN,
    PAIRING_APPROVE_PATH,
    PAIRING_REQUESTS_PATH,
)
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID
from dreamference.node.node_settings import LOOPBACK, NODE_PAIRING_V2, ROLE_PRIMARY, NodeSettings
from dreamference.node.pairing_requests import REQUEST_ID

TIMEOUT_S: Final[int] = 10
MAX_RESPONSE: Final[int] = 8192
AUTH_ENTRIES: Final[str] = "entries"
AUTH_REFUSED: Final[tuple[HTTPStatus, ...]] = (HTTPStatus.UNAUTHORIZED, HTTPStatus.FORBIDDEN)
APPROVED: Final[str] = "approved"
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
        if not NodeSettings.features()[NODE_PAIRING_V2] or NodeSettings.role() != ROLE_PRIMARY:
            return cls._refuse("Node pairing approval requires an opted-in primary.")
        if request_id is not None and not REQUEST_ID.fullmatch(request_id):
            return cls._refuse("Use a request ID from `ragon-admin node approve`.")
        tokens = cls._saved_tokens()
        token = cls._valid_token(tokens.get("access_token"))
        if token is None:
            return cls._refuse("Sign in to this primary with `ragon login` as an admin.")

        try:
            status, answer = cls._request(token, request_id)
            refresh = cls._valid_token(tokens.get("refresh_token"))
            if status in AUTH_REFUSED and refresh is not None:
                # The primary returns the same refresh token. Keep the new access token
                # in memory so a concurrent login or logout can own auth.json writes.
                renewed = cls._refresh_access_token(refresh)
                if renewed is not None:
                    status, answer = cls._request(renewed, request_id)
        except (OSError, HTTPException, ValueError):
            return cls._refuse("Could not read the local accounts service response.")
        return cls._handle_response(status, answer, request_id)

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
    def _saved_tokens() -> dict[str, object]:
        primary_id = NodeIdentity.read()
        if primary_id is None:
            return {}
        home = Path(os.environ.get("CODEX_HOME") or "~/.ragon").expanduser()
        try:
            entry = json.loads((home / "auth.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        if not isinstance(entry, dict):
            return {}
        if AUTH_ENTRIES in entry:
            entries = entry[AUTH_ENTRIES]
            entry = entries.get(primary_id) if isinstance(entries, dict) else None
        tokens = entry.get("tokens") if isinstance(entry, dict) else None
        return tokens if isinstance(tokens, dict) else {}

    @staticmethod
    def _valid_token(token: object) -> str | None:
        return token if isinstance(token, str) and TOKEN_PATTERN.fullmatch(token) else None

    @classmethod
    def _refresh_access_token(cls, refresh: str) -> str | None:
        status, answer = cls._exchange(
            "/oauth/token", fields={"grant_type": "refresh_token", "refresh_token": refresh}
        )
        return cls._valid_token(answer.get("access_token")) if status == HTTPStatus.OK else None

    @classmethod
    def _request(cls, token: str, request_id: str | None) -> tuple[int, dict[str, object]]:
        headers = {"Authorization": f"Bearer {token}"}
        if request_id is None:
            return cls._exchange(PAIRING_REQUESTS_PATH, headers=headers)
        return cls._exchange(PAIRING_APPROVE_PATH, fields={"id": request_id}, headers=headers)

    @staticmethod
    def _exchange(
        path: str,
        *,
        fields: dict[str, str] | None = None,
        headers: dict[str, str] | None = None,
    ) -> tuple[int, dict[str, object]]:
        request_headers = dict(headers or {})
        body = None
        if fields is not None:
            request_headers["Content-Type"] = "application/json"
            body = json.dumps(fields)
        # A direct loopback connection cannot follow redirects or use a shell proxy.
        with closing(HTTPConnection(LOOPBACK, ACCOUNTS_PORT, timeout=TIMEOUT_S)) as connection:
            connection.request("GET" if body is None else "POST", path, body, request_headers)
            response = connection.getresponse()
            if response.status != HTTPStatus.OK:
                return response.status, {}
            response_body = response.read(MAX_RESPONSE + 1)
            if len(response_body) > MAX_RESPONSE:
                raise ValueError("Accounts response is too large")
            answer = json.loads(response_body)
            if not isinstance(answer, dict):
                raise ValueError("Invalid accounts response")
            return response.status, answer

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
        return 0

    @staticmethod
    def _refuse(message: str) -> int:
        sys.stderr.write(f"❌ {message}\n")
        return 1
