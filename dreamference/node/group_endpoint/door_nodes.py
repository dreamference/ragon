"""The list of the cluster's nodes, as the host gives it to the gate.

The gate runs in a container and cannot look a node up on the network. The host writes the list as
`frontdoor-nodes.json` beside the gate's other state, in one rename (`node/door_node_list.py`):

    {"version": 1, "nodes": {"<node id>": {"host": "<address>", "port": 18200, "tested": true}}}

`port` is the node's link port (`ModelGate.link_port`), `tested` whether it passed its self-test,
`problem` why it is held out, `version` and `build` what it was tested with, `speed` its tokens per
second then, and `primary` the build that this primary served then. A pass counts only for the
version and the build this primary serves now: after a change, and when a row or `served.json` does
not name them, the node is held out until it is tested again.
No file, or no node in it, means a primary without nodes. `placement.json` is not this list: it
names machines that may run remote sessions, with their keys, and turns that placement on.
"""

import contextlib
import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final, Self

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError

NODES_FILE: Final[str] = "frontdoor-nodes.json"
VERSION: Final[int] = 1
MAX_PORT: Final[int] = 65535
MAX_SPEED: Final[float] = 1e9
# What this primary serves, written when its model server starts (`ModelGate.write_served`).
SERVED_FILE: Final[str] = "served.json"
# The version of its gate, which can be newer than that start (`ModelGate.write_gate_version`).
GATE_VERSION_FILE: Final[str] = "gate-version.json"
OTHER_VERSION: Final[str] = "version"
OTHER_MODEL: Final[str] = "model"


@dataclass(frozen=True)
class DoorNode:
    """One row of the list.

    Attributes:
        host: Its address.
        port: Its link port.
        tested: It passed its self-test and may take requests.
        problem: Why it is held out; empty for one that passed or was not tested yet.
        passed: The version and the build it passed with; None for one that did not pass.
        speed: Its tokens per second in that test; None when it is not known.
    """

    host: str
    port: int
    tested: bool
    problem: str = ""
    passed: tuple[str, str] | None = None
    speed: float | None = None

    @classmethod
    def parse(cls, node_id: str, row: dict[str, Any], own: tuple[str, str] | None = None) -> Self:
        """Read a row.

        Args:
            node_id: The node.
            row: Its row.
            own: The version and the build this primary serves, when they are known.

        Raises:
            ValueError: The gate cannot use it.
        """
        host, port, tested = row["host"], row["port"], row["tested"]
        problem = row.get("problem", "")
        passed = (row.get("version"), row.get("build"))
        found = (*passed, row.get("primary"))
        usable = isinstance(host, str) and host and isinstance(tested, bool) and type(port) is int
        if not usable or not 0 < port <= MAX_PORT or not isinstance(problem, str):
            raise ValueError(f"not a node: {row!r}")
        try:
            ClusterTls.node_name(node_id)
        except ClusterTlsError as error:
            raise ValueError(str(error)) from error
        if not tested:
            return cls(host, port, False, problem)
        if own is None or not all(isinstance(value, str) and value for value in found):
            return cls(host, port, False)
        if found[0] != own[0]:
            return cls(host, port, False, OTHER_VERSION)
        if found[2] != own[1]:
            return cls(host, port, False, OTHER_MODEL)
        speed = row.get("speed")
        # A node that passed takes requests, whatever stands there for its speed.
        known = isinstance(speed, int | float) and not isinstance(speed, bool)
        reading = speed if known and 0 < (speed or 0) <= MAX_SPEED else None
        return cls(host, port, True, "", (str(passed[0]), str(passed[1])), reading)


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
        own = _own(folder)
        return {name: DoorNode.parse(name, row, own) for name, row in data["nodes"].items()}
    except FileNotFoundError:
        return {}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return None


def _own(folder: Path) -> tuple[str, str] | None:
    try:
        served = json.loads((folder / SERVED_FILE).read_text(encoding="utf-8"))
        version, build = served["version"], served["build"]
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return None
    with contextlib.suppress(OSError, ValueError, KeyError, TypeError, AttributeError):
        gate = json.loads((folder / GATE_VERSION_FILE).read_text(encoding="utf-8"))
        gate_version = gate["version"]
        if isinstance(gate_version, str) and gate_version:
            version = gate_version
    usable = isinstance(version, str) and isinstance(build, str) and version and build
    return (version, build) if usable else None
