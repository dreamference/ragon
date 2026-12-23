"""The nodes of a primary that were paired before 0.9.12 (specs/DREAMFERENCE_FRONTDOOR.md R57, OP29).

An upgrade changes nothing for them: they serve their clients as before, for as long as the admin
likes. So the primary gives such a node no certificate, which would close its ports, and no
requests. Its pairing record says that it waits. `ragon-admin node upgrade <name>` on the primary
is the one step that takes it into the cluster; from then on it accepts only the primary.

Each record says which of the two its node is. So a backup of the primary carries it, and on the
machine it is restored on nothing has to be guessed.
"""

import json
import sys
from typing import Any, Final

from dreamference.node.cluster_tls import ClusterTls

OLD_WAY: Final[str] = "old_way"
FOLLOWS: Final[str] = "follows"  # in a node's `info`; an older release leaves it out
INFO_S: Final[float] = 60.0
WAITS: Final[str] = "works as before 0.9.12 until it is paired: ragon-admin node upgrade {name}"
# What closed there the node says itself (`NodePrimaryOnly`), and the primary repeats it.
NOW_A_NODE: Final[str] = "✅ {name} is a node of this cluster now.\n"
OTHER_ROLE: Final[str] = (
    "it does not follow this primary. Run there: ragon-admin node primary {primary}"
)
# A Mac or Windows node learns the primary's id from the pairing key, since 0.9.12.
NO_ID: Final[str] = (
    "its pairing is from before 0.9.12 and does not name this primary. "
    "Pair it again: ragon-admin node add {name}"
)


class OldWayNodes:
    """Marks the nodes that an upgrade leaves as they are, and takes one into the cluster."""

    @staticmethod
    def waits(record: dict[str, Any]) -> bool:
        """Whether this paired node still works the old way."""
        return record.get(OLD_WAY) is True

    @classmethod
    def names(cls) -> list[str]:
        """Returns the names of the nodes that still work the old way."""
        from dreamference.node.node_pairing import NodePairing

        return [str(record["name"]) for record in NodePairing.paired() if cls.waits(record)]

    @classmethod
    def mark(cls) -> None:
        """Notes in each pairing record that does not say it yet whether this release paired the node.

        This release notes what came of the certificate at each pairing, and before it saves one it
        lists the node as new. A node with neither was paired by an older release.
        """
        from dreamference.node.door_node_list import DoorNodeList
        from dreamference.node.node_certificate import NODES_DIR
        from dreamference.node.node_pairing import NodePairing

        try:
            new = DoorNodeList.read()["new"]
        except (OSError, ValueError):
            new = []  # its own readers say so; a pairing goes on
        for record in NodePairing.paired():
            node = str(record["node"])
            noted = ClusterTls.directory() / NODES_DIR / f"{node}.json"
            if not isinstance(record.get(OLD_WAY), bool):
                cls._note(node, waits=node not in new and not noted.exists())

    @staticmethod
    def _note(node_id: str, *, waits: bool) -> None:
        """Writes it into the record of now, unless the node is being removed."""
        from dreamference.node.node_pairing import NodePairing

        with NodePairing.node_lock(node_id):
            if not NodePairing.is_member(node_id):
                return
            record = json.loads(NodePairing.record_path(node_id).read_text())
            if waits and isinstance(record.get(OLD_WAY), bool):
                return  # paired again since `mark` read it: the new record says so itself
            NodePairing._save({**record, OLD_WAY: waits})

    @classmethod
    def pair(cls, name: str) -> int:
        """`ragon-admin node upgrade <name>`: takes one such node into the cluster.

        A node that cannot take part yet stays as it is.

        Args:
            name: Its name or id.

        Returns:
            int: The exit code.
        """
        from dreamference.node.node_certificate import NodeCertificate
        from dreamference.node.node_pairing import NodePairing
        from dreamference.node.node_pool_check import NodePoolCheck

        if not NodeCertificate.is_primary():
            sys.stdout.write("❌ Only a primary takes nodes into its cluster.\n")
            return 1
        record = NodePairing.find(name)
        if record is None:
            sys.stdout.write(f"❌ No paired node is called {name}.\n")
            return 1
        if not cls.waits(record):
            sys.stdout.write(f"{record['name']} is a node of this cluster already.\n")
            return 0
        warning, reason = "", cls._not_ready(record)
        if not reason:
            warning = NodeCertificate.prepare()
            reason = NodeCertificate.ensure(record)
        if reason:
            sys.stdout.write(f"❌ {record['name']} works as before: {reason}\n")
            return 1
        cls._note(str(record["node"]), waits=False)
        NodePoolCheck.paired(str(record["node"]))
        sys.stdout.write(NOW_A_NODE.format(name=record["name"]))
        return int(bool(warning))

    @staticmethod
    def _not_ready(record: dict[str, Any]) -> str:
        """Asks the node whether it can take part; returns why it cannot, or an empty string."""
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_pairing import INFO_OPERATION, NodePairing

        answer = NodePairing.run(record, INFO_OPERATION, timeout=INFO_S)
        try:
            info = json.loads(answer.stdout) if answer.returncode == 0 else None
        except (TypeError, ValueError):
            info = None
        if not isinstance(info, dict):
            return "it does not answer"
        if FOLLOWS not in info:
            return "it runs an older Ragon; update it first"
        if info[FOLLOWS] == "":
            return NO_ID.format(name=record["name"])
        if info[FOLLOWS] != (own := NodeIdentity.read()):
            return OTHER_ROLE.format(primary=own)
        return ""
