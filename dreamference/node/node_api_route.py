"""Which transport reaches another node: its official Admin API, or SSH.

The rules are those of `docs/dev/admin-api-remote.md`, "Old nodes and version negotiation", and are
settled before anything that changes the target is sent. No node holds a key yet (nothing mints or
verifies one), so in an installation today every command settles on SSH.
"""

import errno
import http.client
import json
import os
import socket
import ssl
import stat
from pathlib import Path
from typing import Any
from urllib.parse import quote, urlsplit

from dreamference.node.node_pairing import NodePairing
from dreamference.node.service_key import is_private_path


class NodeApiRoute:
    """The sender's choice of transport for one operation on one paired node."""

    API = "api"
    SSH = "ssh"
    STOP = "stop"
    NO_KEY = "no node key"
    FILE_SUFFIX = ".api.json"
    FIELDS = ("node", "url", "ca", "key")
    TIMEOUT_S = 5.0
    REPLY_MAX = 1024 * 1024
    PAGE_SIZE = 200
    PAGES_MAX = 50
    NO_LISTENER = (ConnectionRefusedError, TimeoutError, socket.gaierror)
    NO_ROUTE = (errno.ENETUNREACH, errno.EHOSTUNREACH, errno.ENETDOWN, errno.EHOSTDOWN)
    OTHERS_MASK = 0o077
    HTTPS_PORT = 443
    SCHEME = "https"

    @classmethod
    def key_path(cls, node_id: str) -> Path:
        """Args: node_id: The target's id.

        Returns:
            Path: The node key's file, beside the pairing record.
        """
        record = NodePairing.record_path(node_id)
        return record.with_name(record.stem + cls.FILE_SUFFIX)

    @classmethod
    def _trusted_status(cls, key_file: Path, status: os.stat_result) -> bool:
        if not stat.S_ISREG(status.st_mode):
            return False
        if hasattr(os, "getuid"):
            return status.st_uid == os.getuid() and not (status.st_mode & cls.OTHERS_MASK)
        return is_private_path(key_file)

    @classmethod
    def credential(cls, node_id: str) -> dict[str, str] | None:
        """The node key held for one target, with the address and CA it is good for.

        Args:
            node_id: The target's id.

        Returns:
            Optional[Dict[str, str]]: `node`, `url`, `ca` and `key`; None when there is no file,
            it is readable by others or not this user's, or it does not name this node over HTTPS.
        """
        key_file = cls.key_path(node_id)
        try:
            handle = os.open(key_file, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
            with os.fdopen(handle, encoding="utf-8") as stream:
                if not cls._trusted_status(key_file, os.fstat(stream.fileno())):
                    return None
                held = json.loads(stream.read(cls.REPLY_MAX))
        except (OSError, ValueError):
            return None
        if not isinstance(held, dict):
            return None
        if not all(isinstance(held.get(field), str) and held[field] for field in cls.FIELDS):
            return None
        if held["node"] != node_id or not cls._https(held["url"]):
            return None
        return {field: held[field] for field in cls.FIELDS}

    @classmethod
    def _https(cls, url: str) -> bool:
        """Args: url: The held address.

        Returns:
            bool: Whether it is HTTPS with a host and, if it names one, a usable port.
        """
        try:
            address = urlsplit(url)
            _port = address.port
        except ValueError:
            return False
        return address.scheme == cls.SCHEME and bool(address.hostname)

    @classmethod
    def settle(cls, node_id: str, operation: str) -> tuple[str, str]:
        """Settles the transport by asking the target what it offers; nothing is changed.

        Args:
            node_id: The target's id.
            operation: The catalogue action the caller wants to run there.

        Returns:
            Tuple[str, str]: `API`, `SSH` or `STOP`, and why it is not the API (empty for `API`).
        """
        held = cls.credential(node_id)
        if held is None:
            return cls.SSH, cls.NO_KEY
        path = (
            f"/api/admin/v1/nodes/{quote(node_id, safe='')}/capabilities?pageSize={cls.PAGE_SIZE}"
        )
        token = ""
        for _page in range(cls.PAGES_MAX):
            refused, listed, token = cls._page(
                held, path + (token and f"&pageToken={quote(token, safe='')}")
            )
            if refused is not None:
                return refused
            if operation in listed:
                # Listed is the API's to answer, including a refusal because it is unavailable.
                return cls.API, ""
            if not token:
                # The list holds only what this key may do, so an absence may be a refusal.
                return cls.STOP, f"it does not offer {operation} to this node key"
        return cls.STOP, "its list of operations does not end"

    @classmethod
    def _page(cls, held: dict[str, str], path: str) -> tuple[tuple[str, str] | None, set[str], str]:
        """One page of the target's `capabilities`.

        Args:
            held: The credential.
            path: The page's path and query.

        Returns:
            Tuple: `settle`'s answer when the page could not be had, else None; then the ids
            listed and the next page's token.
        """
        refused, listed, token = None, set(), ""
        try:
            status, body = cls._get(held, path)
            if status != http.client.OK:
                # The API is there and answered; a refusal can even be concealed as 404.
                refused = cls.STOP, f"it answered {status}"
            else:
                answered = json.loads(body)
                listed = {item["id"] for item in answered["items"]}
                token = str(answered.get("nextPageToken") or "")
        except ssl.SSLError:
            refused = cls.STOP, "its certificate does not match the pinned one"
        except http.client.HTTPException:
            refused = cls.STOP, "its answer was cut off or unreadable"
        except OSError as error:
            # SSH only when nothing is listening there; anything else reached something.
            if isinstance(error, cls.NO_LISTENER) or error.errno in cls.NO_ROUTE:
                refused = cls.SSH, "not reachable"
            else:
                refused = cls.STOP, "the connection to it broke"
        except (ValueError, KeyError, TypeError, AttributeError, RecursionError):
            refused = cls.STOP, "its list of operations is not readable"
        return refused, listed, token

    @classmethod
    def fallback_line(cls, name: str, reason: str) -> str:
        """Args: name: The target's name. reason: Why the API was not used.

        Returns:
            str: What the command says when it used SSH.
        """
        return f"{name}: no Admin API ({reason}); used SSH."

    @classmethod
    def _get(cls, held: dict[str, str], path: str) -> tuple[int, bytes]:
        """Args: held: The credential. path: The request's path and query.

        Returns:
            Tuple[int, bytes]: `send`'s answer to a GET.
        """
        return cls.send(held, "GET", path, None, {})

    @classmethod
    def send(
        cls,
        held: dict[str, str],
        method: str,
        path: str,
        body: bytes | None,
        extra: dict[str, str],
        timeout: float | None = None,
    ) -> tuple[int, bytes]:
        """One request to the target, trusting only its pinned CA and following no redirect or proxy.

        Args:
            held: The credential.
            method: The HTTP method.
            path: The request's path and query.
            body: The request's body, if any.
            extra: Headers beside the credential. A body is JSON unless they say otherwise.
            timeout: Seconds to wait; the probe's `TIMEOUT_S` when not given.

        Returns:
            Tuple[int, bytes]: The status and the body, cut at `REPLY_MAX`.
        """
        address = urlsplit(held["url"])
        context = ssl.create_default_context(cadata=held["ca"])
        connection = http.client.HTTPSConnection(
            str(address.hostname),
            address.port or cls.HTTPS_PORT,
            context=context,
            timeout=timeout or cls.TIMEOUT_S,
        )
        try:
            kind = {} if body is None else {"Content-Type": "application/json"}
            headers: dict[str, Any] = {"Authorization": f"Bearer {held['key']}", **kind, **extra}
            connection.request(method, path, body=body, headers=headers)
            answer = connection.getresponse()
            return answer.status, answer.read(cls.REPLY_MAX)
        finally:
            connection.close()
