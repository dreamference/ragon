"""The first node whose backup is restored here, and whether it still answers.

A restore makes this node the forge's only node, so it is refused while the first node of before
is up: two forges would take pushes. Only that node counts; another fleet's forge on the same
network does not stop a restore.
"""

import json
import socket
from pathlib import Path
from typing import Final

from dreamference.forge.forge_settings import HTTP_PORT, ROLE_RECORD, SERVICE_TYPE, ForgeSettings

SSH_PORT: Final[int] = 22
ANSWER_TIMEOUT_S: Final[float] = 3.0


class ForgeFirstNode:
    """Names the first node of before a restore and asks the network for it."""

    @classmethod
    def known(cls, folder: Path) -> list[str]:
        """List the ids that may be the first node of before, the likeliest first.

        Args:
            folder: The backup set to restore.

        Returns:
            list[str]: The node the set came from, the one an old copy followed and the primary
            this node is paired with; never this node.
        """
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_primary_only import NodePrimaryOnly

        mine = NodeIdentity.read()
        ids = [
            cls.origin(folder),
            ForgeSettings.state().get("record_node"),
            NodePrimaryOnly.primary(),
        ]
        return list(dict.fromkeys(str(node) for node in ids if node and node != mine))

    @classmethod
    def origin(cls, folder: Path) -> str | None:
        """Read which node a backup set was taken on.

        Args:
            folder: The backup set.

        Returns:
            str | None: The node's id, or None when the manifest does not say.
        """
        try:
            manifest = json.loads((folder / "manifest.json").read_text())
        except (OSError, ValueError):
            return None
        return manifest.get("node") if isinstance(manifest, dict) else None

    @classmethod
    def look(cls, known: list[str]) -> tuple[str, str]:
        """Look for the first node on the network.

        Args:
            known: `known()`'s ids.

        Returns:
            tuple[str, str]: What to call the first node (its name when it is still announced, else
            its id, empty when unknown), and the name of a known one that answers, else empty.
        """
        from dreamference.node.node_browser import NodeBrowser

        if not known:
            return "", ""
        forges = NodeBrowser.browse_service(SERVICE_TYPE)
        label, answering = known[0], ""
        # Of the first id any announcement counts; of the others only a running forge does.
        entries = [(entry, True) for entry in forges]
        entries += [(entry, False) for entry in NodeBrowser.browse()]
        for entry, is_forge in entries:
            node = entry.get("node")
            if node not in known:
                continue
            name = entry.get("name") or node
            if node == known[0]:
                label = name
            elif not is_forge or entry.get("role") != ROLE_RECORD:
                continue
            if not answering and cls.answers(entry.get("address") or ""):
                answering = name
        return label, answering

    @classmethod
    def answers(cls, address: str) -> bool:
        """Ask one address; the network may still announce a machine that is gone.

        Args:
            address: The address the node was announced with.

        Returns:
            bool: Whether a machine answers there, also when it refuses the port.
        """
        if not address:
            return False
        for port in (HTTP_PORT, SSH_PORT):
            try:
                socket.create_connection((address, port), timeout=ANSWER_TIMEOUT_S).close()
            except ConnectionRefusedError:
                return True
            except OSError:
                continue
            return True
        return False
