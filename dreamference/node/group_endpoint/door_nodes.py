"""The list of the cluster's nodes, as the host gives it to the gate.

The gate runs in a container and cannot look a node up on the network. The host writes the list as
`frontdoor-nodes.json` beside the gate's other state, in one rename:

    {"version": 1, "nodes": {"<node id>": {"host": "<address>", "port": 18200, "tested": true}}}

`port` is the node's link port (`ModelGate.link_port`), `tested` whether it passed its self-test.
No file, or no node in it, means a primary without nodes. `placement.json` is not this list: it
names machines that may run remote sessions, with their keys, and turns that placement on.
"""

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError

NODES_FILE: Final[str] = "frontdoor-nodes.json"
VERSION: Final[int] = 1
MAX_PORT: Final[int] = 65535


@dataclass(frozen=True)
class DoorNode:
    """One row of the list."""

    host: str
    port: int
    tested: bool


def read_door_nodes(folder: Path) -> dict[str, DoorNode] | None:
    """Read the list.

    Args:
        folder: The gate's state folder.

    Returns:
        The nodes by id, empty when there is no file; None when the file cannot be used, and then
        the caller keeps the list it has.
    """
    try:
        data = json.loads((folder / NODES_FILE).read_text(encoding="utf-8"))
        if data["version"] != VERSION:
            return None
        return {node_id: _row(node_id, row) for node_id, row in data["nodes"].items()}
    except FileNotFoundError:
        return {}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return None


def _row(node_id: str, row: dict[str, Any]) -> DoorNode:
    host, port, tested = row["host"], row["port"], row["tested"]
    usable = isinstance(host, str) and host and isinstance(tested, bool) and type(port) is int
    if not usable or not 0 < port <= MAX_PORT:
        raise ValueError(f"not a node: {row!r}")
    try:
        ClusterTls.node_name(node_id)
    except ClusterTlsError as error:
        raise ValueError(str(error)) from error
    return DoorNode(host, port, tested)
