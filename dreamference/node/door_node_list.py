"""The one writer of `frontdoor-nodes.json`, the primary's list of its nodes (FRONTDOOR §2.6, R41, R42).

The model gate reads the list (`group_endpoint/door_nodes.py`) and sends requests to the rows with
`tested`. Everything else in it is for people and for the next test. A row:

    {"host", "port", "tested",      what the gate needs
     "problem", "detail",           why the node is held out: a word of `node_self_test.py`, a sentence
     "waiting",                     why its self-test could not run yet; no verdict
     "version", "build", "speed",   what the last self-test found; the speed in tokens per second
     "primary",                     the build this primary served then; a pass counts for no other
     "tested_at"}                   when that was, in seconds since 1970

Beside `nodes`, `new` names the nodes that were just paired and may still get the model, and
`primary` has the speed of the primary's own model, which the nodes' speeds are compared with.

`advisors`, when there is one, has the cluster's advisor machines: `{"host", "port", "peer"}` by node
id, where `peer` is the machine with the other half. They stand in `nodes` no more, so the gate sends
them no coder request (FRONTDOOR R34, tracker #2862).

Each change is one read, one change and one rename under one lock. Nothing slow runs inside it.
"""

import json
import os
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any

from dreamference.config.file_lock import FileLock
from dreamference.node.group_endpoint.door_nodes import NODES_FILE, VERSION, DoorNode
from dreamference.node.node_pairing import NodePairing

Row = dict[str, Any]


class DoorNodeList:
    """Reads and changes the list of the nodes."""

    @classmethod
    def path(cls) -> Path:
        """Return where the gate of this machine reads the list."""
        from dreamference.vllm_server import model_gate

        return model_gate.GATE_DIR / NODES_FILE

    @classmethod
    def read(cls) -> dict[str, Any]:
        """Return the whole list, an empty one when there is none.

        Raises:
            ValueError: Another release wrote it, in a form this one does not know. A file that is
                no JSON, as after a power cut, counts as none: the next pass fills it again.
        """
        empty: dict[str, Any] = {"version": VERSION, "nodes": {}, "new": [], "primary": {}}
        try:
            found = json.loads(cls.path().read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError):
            return empty
        if (
            not isinstance(found, dict)
            or found.get("version") != VERSION
            or not isinstance(found.get("nodes"), dict)
        ):
            raise ValueError(f"{cls.path()} is not a list of nodes that this release knows")
        return {**empty, **found}

    @classmethod
    def rows(cls) -> dict[str, Row]:
        """Return the nodes by id, held-out ones with their reason; for Admin's Nodes page too."""
        rows: dict[str, Row] = cls.read()["nodes"]
        return rows

    @classmethod
    def in_use(cls) -> bool:
        """Tell whether this machine's gate forwards requests to nodes: a run calls none itself then."""
        try:
            return bool(cls.rows())
        except ValueError:  # a newer release's list: there are nodes, whatever it says of them
            return True

    @classmethod
    def welcome(cls, node_id: str) -> None:
        """Note a node that was just paired: it may get the model from here if it serves none."""

        def change(found: dict[str, Any]) -> None:
            if node_id not in found["new"]:
                found["new"].append(node_id)

        cls._change(change)

    @classmethod
    def pairing_now(cls, within: float) -> bool:
        """Tell whether a node was marked as new in the last seconds and has no pairing yet.

        Args:
            within: How long ago the list may have been written for that, in seconds.
        """
        return any(
            not NodePairing.record_path(node_id).is_file() for node_id in cls.read()["new"]
        ) and (0 <= time.time() - cls.path().stat().st_mtime < within)

    @classmethod
    def settled(cls, node_id: str) -> None:
        """Note that a node needs no model from here any more."""

        def change(found: dict[str, Any]) -> None:
            found["new"] = [name for name in found["new"] if name != node_id]

        cls._change(change)

    @classmethod
    def place(cls, node_id: str, host: str, port: int) -> None:
        """Write where a paired node is. A node without a row gets one, not tested yet.

        Args:
            node_id: The node. One whose pairing is gone by now gets no row.
            host: Its address, as the gate's container can reach it: a number, not a name.
            port: Its link port.
        """

        def change(found: dict[str, Any]) -> None:
            if not NodePairing.record_path(node_id).is_file():
                return
            row = found["nodes"].setdefault(node_id, {"tested": False, "problem": ""})
            row.update(host=host, port=port)

        cls._change(change)

    @classmethod
    def note(cls, node_id: str, **fields: object) -> None:
        """Change fields of a node's row; without a row it was removed, and it stays so."""

        def change(found: dict[str, Any]) -> None:
            if node_id in found["nodes"]:
                found["nodes"][node_id].update(fields)

        cls._change(change)

    @classmethod
    def judged(cls, node_id: str, problem: str, detail: str, **found: object) -> None:
        """Write the result of a self-test: the node takes requests, or it is held out.

        Args:
            node_id: The node.
            problem: The word for what is wrong; empty when it passed.
            detail: The same as a sentence.
            **found: `version`, `build`, `primary` and `speed`.
        """
        cls.note(
            node_id,
            tested=not problem,
            problem=problem,
            detail=detail,
            waiting="",
            tested_at=int(time.time()),
            **found,
        )

    @classmethod
    def advisors(cls) -> dict[str, Row]:
        """Return the machines that answer the advisor's questions, by id."""
        rows: dict[str, Row] = cls.read().get("advisors", {})
        return rows

    @classmethod
    def advisor(
        cls, node_id: str, place: tuple[str, int], peer: str, peers: list[str] | None = None
    ) -> None:
        """Write that a paired node answers the advisor's questions, and take it off the nodes.

        It gets no model from here any more, also when the advisor is down. What it says of its
        peer changes nothing for that one: each machine is judged by its own answers.

        Args:
            node_id: The node. One whose pairing is gone by now gets no row.
            place: The address and the port of its advisor.
            peer: The node id of the machine with the other half; empty when it is not known.
            peers: Every other machine of a chain of more than two, by node id.
        """

        def change(found: dict[str, Any]) -> None:
            if not NodePairing.record_path(node_id).is_file():
                return
            row: Row = {"host": place[0], "port": place[1], "peer": peer}
            if peers:
                row["peers"] = peers
            found.setdefault("advisors", {})[node_id] = row
            found["nodes"].pop(node_id, None)
            found["new"] = [name for name in found["new"] if name != node_id]

        cls._change(change)

    @classmethod
    def advisor_peers(cls) -> set[str]:
        """Return the ids that the advisor machines name as their other half; they may be wrong."""
        return {
            str(name)
            for row in cls.advisors().values()
            for name in (row["peer"], *row.get("peers", []))
        }

    @classmethod
    def unlist(cls, node_id: str) -> None:
        """Remove a paired node's row; the next look at which it answers adds it again."""
        cls._change(lambda found: found["nodes"].pop(node_id, None))

    @classmethod
    def no_advisor(cls, node_id: str) -> None:
        """Note that a node runs no advisor any more; the next look takes it as any other node."""
        cls._change(lambda found: cls._drop_advisor(found, node_id))

    @staticmethod
    def _drop_advisor(found: dict[str, Any], node_id: str) -> None:
        advisors = found.get("advisors", {})
        advisors.pop(node_id, None)
        if not advisors:
            found.pop("advisors", None)

    @classmethod
    def forget(cls, node_id: str) -> None:
        """Remove a node: the gate sends it nothing more and ends what still runs there.

        Call it after the pairing record is gone, else the next pass adds the node again.
        """

        def change(found: dict[str, Any]) -> None:
            found["nodes"].pop(node_id, None)
            cls._drop_advisor(found, node_id)
            found["new"] = [name for name in found["new"] if name != node_id]

        cls._change(change)

    @classmethod
    def keep(cls) -> None:
        """Remove every node that is not paired any more.

        One that is only marked as new stays: its pairing may be saved in this moment.
        """

        def change(found: dict[str, Any]) -> None:
            for node_id in list(found["nodes"]):
                if not NodePairing.is_member(node_id):
                    del found["nodes"][node_id]
            for node_id in list(found.get("advisors", {})):
                if not NodePairing.is_member(node_id):
                    cls._drop_advisor(found, node_id)

        if cls.path().exists():
            cls._change(change)

    @classmethod
    def primary_speed(cls, speed: float, version: str, build: str) -> None:
        """Keep the speed of the primary's own model, with what it was measured on."""
        reading = {"speed": speed, "version": version, "build": build}
        cls._change(lambda found: found.update(primary=reading))

    @classmethod
    def _change(cls, change: Callable[[dict[str, Any]], None]) -> None:
        path = cls.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.with_name(f".{path.name}.lock").open("a+b") as lock:
            FileLock.lock(lock)
            found = cls.read()
            before = json.dumps(found)
            change(found)
            # One row the gate cannot use would make it ignore the whole list.
            for node_id, row in found["nodes"].items():
                DoorNode.parse(node_id, row)
            text = json.dumps(found)
            if text == before:
                return
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            staging.write_text(text + "\n", encoding="utf-8")
            staging.replace(path)
