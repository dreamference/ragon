"""Which transport reaches another node: its official Admin API, or SSH.

The rules are those of `docs/dev/admin-api-remote.md`, "Old nodes and version negotiation", and are
settled before anything that changes the target is sent. Nothing calls this yet: a target accepts
no node key until the web server verifies one.
"""

import http.client
import json
import os
import ssl
import stat
from pathlib import Path
from typing import Any
from urllib.parse import quote, urlsplit

from dreamference.node.node_pairing import NodePairing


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
    def credential(cls, node_id: str) -> dict[str, str] | None:
        """The node key held for one target, with the address and CA it is good for.

        Args:
            node_id: The target's id.

        Returns:
            Optional[Dict[str, str]]: `node`, `url`, `ca` and `key`; None when there is no file,
            it is readable by others or not this user's, or it does not name this node over HTTPS.
        """
        try:
            handle = os.open(cls.key_path(node_id), os.O_RDONLY | os.O_NOFOLLOW)
            with os.fdopen(handle, encoding="utf-8") as stream:
                status = os.fstat(stream.fileno())
                if (
                    not stat.S_ISREG(status.st_mode)
                    or status.st_uid != os.getuid()
                    or status.st_mode & cls.OTHERS_MASK
                ):
                    return None
                held = json.loads(stream.read(cls.REPLY_MAX))
        except (OSError, ValueError):
            return None
        if not isinstance(held, dict):
            return None
        if not all(isinstance(held.get(field), str) and held[field] for field in cls.FIELDS):
            return None
        if held["node"] != node_id or urlsplit(held["url"]).scheme != cls.SCHEME:
            return None
        return {field: held[field] for field in cls.FIELDS}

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
        try:
            status, body = cls._get(
                held, f"/api/admin/v1/nodes/{quote(node_id, safe='')}/capabilities"
            )
        except ssl.SSLError:
            return cls.STOP, "its certificate does not match the pinned one"
        except (OSError, http.client.HTTPException):
            return cls.SSH, "not reachable"
        if status != http.client.OK:
            # A refusal can be concealed as 404, so no status here is taken for a missing API.
            return cls.STOP, f"it answered {status}"
        return cls._offered(body, operation)

    @classmethod
    def _offered(cls, body: bytes, operation: str) -> tuple[str, str]:
        """Args: body: The target's `capabilities` answer. operation: The wanted action.

        Returns:
            Tuple[str, str]: `settle`'s answer for a target that answered.
        """
        try:
            listed = {item["id"] for item in json.loads(body)["items"] if item.get("available")}
        except (ValueError, KeyError, TypeError, AttributeError):
            return cls.STOP, "its list of operations is not readable"
        if operation not in listed:
            return cls.SSH, f"it does not offer {operation}"
        return cls.API, ""

    @classmethod
    def fallback_line(cls, name: str, reason: str) -> str:
        """Args: name: The target's name. reason: Why the API was not used.

        Returns:
            str: What the command says when it used SSH.
        """
        return f"{name}: no Admin API ({reason}); used SSH."

    @classmethod
    def _get(cls, held: dict[str, str], path: str) -> tuple[int, bytes]:
        """One GET to the target, trusting only its pinned CA and following no redirect or proxy.

        Args:
            held: The credential.
            path: The request's path and query.

        Returns:
            Tuple[int, bytes]: The status and the body, cut at `REPLY_MAX`.
        """
        address = urlsplit(held["url"])
        context = ssl.create_default_context(cadata=held["ca"])
        connection = http.client.HTTPSConnection(
            str(address.hostname),
            address.port or cls.HTTPS_PORT,
            context=context,
            timeout=cls.TIMEOUT_S,
        )
        try:
            headers: dict[str, Any] = {"Authorization": f"Bearer {held['key']}"}
            connection.request("GET", path, headers=headers)
            answer = connection.getresponse()
            return answer.status, answer.read(cls.REPLY_MAX)
        finally:
            connection.close()
