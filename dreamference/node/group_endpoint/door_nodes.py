"""The list of the cluster's nodes, as the host gives it to the gate.

The gate runs in a container and cannot look a node up on the network. The host writes the list as
`frontdoor-nodes.json` beside the gate's other state, in one rename (`node/door_node_list.py`):

    {"version": 1, "nodes": {"<node id>": {"host": "<address>", "port": 18200, "tested": true}}}

`port` is the node's link port (`ModelGate.link_port`), `tested` whether it passed its self-test,
`problem` why it is held out, `version` and `build` what it was tested with. A node that was tested
for another version than the one this primary serves now is held out until it is tested again.
No file, or no node in it, means a primary without nodes. `placement.json` is not this list: it
names machines that may run remote sessions, with their keys, and turns that placement on.
"""

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final, Self

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError

NODES_FILE: Final[str] = "frontdoor-nodes.json"
VERSION: Final[int] = 1
MAX_PORT: Final[int] = 65535
# What this primary serves, written when its model server starts (`ModelGate.write_served`).
SERVED_FILE: Final[str] = "served.json"
OTHER_VERSION: Final[str] = "version"


@dataclass(frozen=True)
class DoorNode:
    """One row of the list.

    Attributes:
        host: Its address.
        port: Its link port.
        tested: It passed its self-test and may take requests.
        problem: Why it is held out; empty for one that passed or was not tested yet.
        passed: The version and the build it passed with; None in a row that does not name them.
    """

    host: str
    port: int
    tested: bool
    problem: str = ""
    passed: tuple[str, str] | None = None

    @classmethod
    def parse(cls, node_id: str, row: dict[str, Any], version: str | None = None) -> Self:
        """Read a row.

        Args:
            node_id: The node.
            row: Its row.
            version: The version this primary serves, when it is known.

        Raises:
            ValueError: The gate cannot use it.
        """
        host, port, tested = row["host"], row["port"], row["tested"]
        problem = row.get("problem", "")
        found = (row.get("version"), row.get("build"))
        usable = isinstance(host, str) and host and isinstance(tested, bool) and type(port) is int
        if not usable or not 0 < port <= MAX_PORT or not isinstance(problem, str):
            raise ValueError(f"not a node: {row!r}")
        try:
            ClusterTls.node_name(node_id)
        except ClusterTlsError as error:
            raise ValueError(str(error)) from error
        if not tested or not all(isinstance(value, str) for value in found):
            return cls(host, port, tested, "" if tested else problem)
        if version is not None and found[0] != version:
            return cls(host, port, False, OTHER_VERSION)
        return cls(host, port, True, "", (str(found[0]), str(found[1])))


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
        version = _own_version(folder)
        return {name: DoorNode.parse(name, row, version) for name, row in data["nodes"].items()}
    except FileNotFoundError:
        return {}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return None


def _own_version(folder: Path) -> str | None:
    try:
        version = json.loads((folder / SERVED_FILE).read_text(encoding="utf-8"))["version"]
    except (OSError, ValueError, KeyError, TypeError):
        return None
    return version if isinstance(version, str) else None
