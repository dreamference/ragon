"""The nodes that were removed but have not deleted the cluster's secrets yet (FRONTDOOR R44).

A node is removed at once, also one that is off or lost. What the primary needs to reach it again,
its pairing record and its pinned host key, is kept in `nodes/removed/` until the node has confirmed
that the secrets are gone. `ragon-admin node check` asks it every minute.

A record here gives the node nothing: it is not paired, its certificate is revoked, and the gate
does not know it.
"""

import json
import shlex
import subprocess
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_certificate import FAILURES, NODE_TIMEOUT_S, NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_leave import LEAVE_PURPOSE
from dreamference.node.node_pairing import (
    FORCED_COMMAND_REFUSAL_EXIT,
    PERMISSION_DENIED,
    NodePairing,
)

LEAVE_OPERATION: Final[str] = "cluster-leave"
UNPAIR_OPERATION: Final[str] = "unpair"
FOLDER: Final[str] = "removed"
REASON: Final[str] = "why"
REMOVED_AT: Final[str] = "removed_at"
MAX_REASON: Final[int] = 200
NOT_REACHED: Final[str] = "it did not answer"
KEY_REFUSED: Final[str] = (
    "it takes no request from this primary any more: it has left already, or was set up again"
)
CANNOT: Final[str] = (
    "its release cannot delete the cluster's secrets by itself. On it, delete node.pem, node.key and "
    "trust.pem in ~/.local/share/dreamference/cluster-tls and ~/.config/dreamference/service-key"
)


class RemovedNodes:
    """Keeps the removed nodes, and tells each to delete the cluster's secrets."""

    @classmethod
    def path(cls, node_id: str) -> Path:
        """Returns where a removed node is kept.

        Raises:
            ValueError: It is no node id.
        """
        record = NodePairing.record_path(node_id)
        return record.parent / FOLDER / record.name

    @classmethod
    def all(cls) -> list[dict[str, Any]]:
        """Returns the records of the nodes that still hold secrets, by name."""
        found = []
        for path in (NodePairing.nodes_dir() / FOLDER).glob("*.json"):
            try:
                record = json.loads(path.read_text(encoding="utf-8"))
                if cls.path(record["node"]) == path:
                    found.append({**record, "name": str(record.get("name") or record["node"])})
            except (OSError, ValueError, KeyError, TypeError):
                continue
        return sorted(found, key=lambda record: record["name"])

    @classmethod
    def find(cls, name: str) -> dict[str, Any] | None:
        """Returns a removed node by its name or id."""
        wanted = name.strip().lower()
        return next(
            (each for each in cls.all() if wanted in (each["name"].lower(), each["node"].lower())),
            None,
        )

    @classmethod
    def keep(cls, record: dict[str, Any]) -> None:
        """Ends a node's pairing, and keeps what is needed to tell it.

        Raises:
            OSError: The files could not be written; the node may be paired still.
        """
        node_id = str(record["node"])
        kept = {**record, REMOVED_AT: int(time.time()), REASON: ""}
        kept.pop("wipe_token", None)  # it would delete the owner's sessions too
        ClusterTls.write(cls.path(node_id), (json.dumps(kept, indent=2) + "\n").encode())
        (NodePairing.nodes_dir() / "model-probe" / f"{node_id}.json").unlink(missing_ok=True)
        NodePairing.record_path(node_id).unlink(missing_ok=True)

    @classmethod
    def _forget(cls, node_id: str) -> None:
        with cls._lock():
            cls.path(node_id).unlink(missing_ok=True)

    @classmethod
    def drop(cls, node_id: str) -> None:
        """Forgets a removed node and its pinned host key.

        Raises:
            OSError: The pin could not be removed; the node is kept.
        """
        known_hosts = NodePairing.known_hosts()
        if known_hosts.exists():
            alias = NodePairing.host_alias(node_id)
            done = subprocess.run(
                ["ssh-keygen", "-q", "-R", alias, "-f", str(known_hosts)],
                capture_output=True,
                text=True,
                check=False,
            )
            if done.returncode != 0:
                raise OSError("Could not remove the node's host pin")
        cls._forget(node_id)
        NodeCertificate.forget(node_id)

    @classmethod
    def tell(cls, record: dict[str, Any]) -> tuple[bool, str]:
        """Asks a removed node to delete the cluster's secrets.

        Args:
            record: Its record.

        Returns:
            tuple[bool, str]: Whether it is done with, and what a person should know: why it is not,
            or what is left to do by hand.
        """
        node_id = str(record["node"])
        if NodePairing.record_path(node_id).is_file():
            cls._forget(node_id)  # paired again: its new certificate and pin stay
            return True, ""
        try:
            if node_id in DoorNodeList.read()["new"]:  # it is being paired again right now
                return False, NOT_REACHED
            left, remark = cls._ask(record)
            if left:
                cls.drop(node_id)
                return True, remark
        except FAILURES as error:
            remark = str(error) or type(error).__name__
        cls._note(node_id, remark)
        return False, remark

    @classmethod
    def _ask(cls, record: dict[str, Any]) -> tuple[bool, str]:
        nothing = NodeCertificateReceiver.digest("", "")
        body = json.dumps({"token": NodeCertificate.signed(record, LEAVE_PURPOSE, nothing)})
        answer = NodePairing.run(
            record, LEAVE_OPERATION, input_text=body + "\n", timeout=NODE_TIMEOUT_S
        )
        if answer.returncode == 0:
            return True, ""
        if answer.returncode == FORCED_COMMAND_REFUSAL_EXIT:
            # An older release, or a Mac or Windows node: it can only let go of this machine's key.
            NodeCertificate.withdraw(record)
            answer = NodePairing.run(record, UNPAIR_OPERATION, timeout=NODE_TIMEOUT_S)
            if answer.returncode == 0:
                return True, CANNOT
        said = " ".join((answer.stderr or "").split())[-MAX_REASON:]
        return False, KEY_REFUSED if PERMISSION_DENIED in said.lower() else said or NOT_REACHED

    @classmethod
    def lines(cls) -> list[str]:
        """Returns a line for each removed node that still holds the cluster's secrets."""
        return [
            f"{record['name']}: removed, but the cluster's secrets are still on it "
            f"({record.get(REASON) or NOT_REACHED}). It is asked every minute to delete them. "
            f"If it is gone for good: {cls.give_up(record['name'])}"
            for record in cls.all()
            if not NodePairing.record_path(record["node"]).is_file()
        ]

    @staticmethod
    def give_up(name: str) -> str:
        """Returns the command that stops asking a removed node."""
        return f"ragon-admin node remove {shlex.quote(name)} --local-only"

    @classmethod
    def _note(cls, node_id: str, why: str) -> None:
        path = cls.path(node_id)
        with cls._lock():
            if not path.is_file():  # told by another run meanwhile, or paired again
                return
            record = json.loads(path.read_text(encoding="utf-8"))
            if record.get(REASON) != why:
                ClusterTls.write(path, (json.dumps({**record, REASON: why}) + "\n").encode())

    @classmethod
    @contextmanager
    def _lock(cls) -> Iterator[None]:
        folder = NodePairing.nodes_dir() / FOLDER
        folder.mkdir(parents=True, exist_ok=True)
        with (folder / ".lock").open("a+b") as lock:
            FileLock.lock(lock)
            yield
