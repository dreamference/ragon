"""Primary CLI client for pending node pairing requests."""

import json
import os
import re
import sys
import time
from collections.abc import Iterator
from contextlib import closing, contextmanager
from http import HTTPStatus
from http.client import HTTPConnection, HTTPException
from pathlib import Path
from tempfile import NamedTemporaryFile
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
from dreamference.node.service_key import set_windows_acl

TIMEOUT_S: Final[int] = 10
# The launcher's rule for auth.json.lock (ragon-rs/src/auth/switcher.rs).
LOCK_WAIT_S: Final[float] = 10.0
LOCK_POLL_S: Final[float] = 0.05
LOCK_STALE_S: Final[float] = 30.0
MAX_RESPONSE: Final[int] = 8192
AUTH_ENTRIES: Final[str] = "entries"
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
        if not NodeSettings.features()[NODE_PAIRING_V2] or NodeSettings.role() != ROLE_PRIMARY:
            return cls._refuse("Node pairing approval requires an opted-in primary.")
        if request_id is not None and not REQUEST_ID.fullmatch(request_id):
            return cls._refuse("Use a request ID from `ragon-admin node approve`.")
        primary_id = NodeIdentity.read()
        if primary_id is None:
            return cls._refuse("Sign in to this primary with `ragon login` as an admin.")
        home = Path(os.environ.get("CODEX_HOME") or "~/.ragon").expanduser()
        auth_file = home / "auth.json"
        tokens = cls._auth_tokens(cls._read_auth(auth_file), primary_id)
        token = cls._valid_token(tokens.get("access_token"))
        if token is None:
            return cls._refuse("Sign in to this primary with `ragon login` as an admin.")

        try:
            status, answer = cls._request(token, request_id)
            if status in AUTH_REFUSED and cls._valid_token(tokens.get("refresh_token")) is not None:
                renewed = cls._refresh_access_token(auth_file, primary_id, token)
                if renewed is not None:
                    status, answer = cls._request(renewed, request_id)
        except (OSError, HTTPException, ValueError) as error:
            locked = isinstance(error, BlockingIOError)
            return cls._refuse(
                str(error) if locked else "Could not read the local accounts service response."
            )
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
    def _read_auth(auth_file: Path) -> dict[str, object]:
        try:
            document = json.loads(auth_file.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return document if isinstance(document, dict) else {}

    @staticmethod
    def _auth_tokens(document: dict[str, object], primary_id: str) -> dict[str, object]:
        entry: object = document
        if AUTH_ENTRIES in document:
            entries = document[AUTH_ENTRIES]
            entry = entries.get(primary_id) if isinstance(entries, dict) else None
        tokens = entry.get("tokens") if isinstance(entry, dict) else None
        return tokens if isinstance(tokens, dict) else {}

    @staticmethod
    def _valid_token(token: object) -> str | None:
        return token if isinstance(token, str) and TOKEN_PATTERN.fullmatch(token) else None

    @staticmethod
    @contextmanager
    def _auth_lock(auth_file: Path) -> Iterator[None]:
        """Holds the exclusive-create lock that the launcher takes for auth.json writes.

        Raises:
            BlockingIOError: Another process kept the lock for longer than the wait.
        """
        lock = auth_file.with_suffix(".json.lock")
        give_up = time.monotonic() + LOCK_WAIT_S
        while True:
            try:
                with lock.open("xb"):
                    break
            except FileExistsError:
                pass
            try:
                stale = time.time() - lock.stat().st_mtime > LOCK_STALE_S
            except FileNotFoundError:
                continue
            if stale:
                lock.unlink(missing_ok=True)
            elif time.monotonic() > give_up:
                raise BlockingIOError(
                    f"Your sign-in could not be renewed: another ragon holds {lock}. "
                    "Run this command again in a moment."
                )
            else:
                time.sleep(LOCK_POLL_S)
        try:
            yield
        finally:
            lock.unlink(missing_ok=True)

    @classmethod
    def _refresh_access_token(cls, auth_file: Path, primary_id: str, rejected: str) -> str | None:
        with cls._auth_lock(auth_file):
            document = cls._read_auth(auth_file)
            tokens = cls._auth_tokens(document, primary_id)
            if tokens.get("access_token") != rejected:
                # Another process renewed it since this one read the file.
                return cls._valid_token(tokens.get("access_token"))
            refresh = cls._valid_token(tokens.get("refresh_token"))
            if refresh is None:
                return None
            status, answer = cls._exchange(
                "/oauth/token", fields={"grant_type": "refresh_token", "refresh_token": refresh}
            )
            if status != HTTPStatus.OK:
                return None
            updated = {key: cls._valid_token(answer.get(key)) for key in TOKEN_FIELDS}
            if None in updated.values():
                return None
            if updated["refresh_token"] != refresh:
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
