"""The model servers one run can spread its tasks over (specs/DREAMFERENCE_RAGON_NODE.md §12.3).

A *lane* is one model server and the share of its KV pool a run may use. This machine's server is
always the first lane; a paired node serving the **same model** is a replica and adds a lane of its
own, sized from that node's own KV pool. The tasks still run here (their worktrees, scopes and
containers are this machine's); only their model requests go to the other node. A session stays on
the lane it started on, because the prefix cache is per server.

A paired node is left out, with the reason in the run's notes, when it does not answer over the
pairing, when its own night or benchmark run holds its runner lock, when its model server does not
answer, or when it serves another model: a run measures one configuration.

None of this holds where this machine's gate forwards requests to its nodes itself (the FrontDoor,
specs/DREAMFERENCE_FRONTDOOR.md §2.8): the gate is then the one lane, and places every request.
"""

import json
from collections.abc import Callable
from typing import Any, Final

from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.lane_probes import LaneProbes
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing

# What `[night] nodes` / `[swe_bench] nodes` may say besides a list of names.
NODES_PAIRED: Final[str] = "paired"
NODES_NONE: Final[tuple] = ("none", "off", "false", "")

# The report's line where the gate forwards to the nodes.
THROUGH_THE_PRIMARY: Final[str] = (
    "The other nodes answer through this machine, the primary: no node is called directly."
)

# Only an IPv6 address carries a colon in its own text.
IPV6_MARK: Final[str] = ":"


class NodeLanes:
    """Builds the lanes of a night or benchmark run."""

    @classmethod
    def wanted(cls, setting: object) -> list[str] | None:
        """Reads the `nodes` setting.

        Args:
            setting: `"paired"` (the default: every paired node), `"none"`, `false`, or a list of
                paired nodes' names.

        Returns:
            Optional[List[str]]: The names asked for, `[]` for none, or None for every paired node.
        """
        if setting is None or setting is True:
            return None
        if isinstance(setting, (list, tuple)):
            return [str(name).strip() for name in setting if str(name).strip()]
        text = str(setting).strip().lower()
        if text == NODES_PAIRED:
            return None
        if text in NODES_NONE:
            return []
        return [name.strip() for name in str(setting).split(",") if name.strip()]

    @classmethod
    def info(cls, record: dict[str, Any]) -> dict[str, Any] | None:
        """Asks a paired node about itself over the pairing.

        Args:
            record: The paired node's record.

        Returns:
            Optional[Dict[str, Any]]: Its `info` answer, or None when it does not answer.
        """
        answer = NodePairing.run(record, "info")
        if answer.returncode != 0:
            return None
        for line in answer.stdout.splitlines():
            if line.startswith("{"):
                try:
                    parsed = json.loads(line)
                except ValueError:
                    return None
                return parsed if isinstance(parsed, dict) else None
        return None

    @classmethod
    def url_host(cls, address: str) -> str:
        """Args: address: An IP address.

        Returns:
            str: The address as it goes in a URL (IPv6 in brackets).
        """
        return f"[{address}]" if IPV6_MARK in address and not address.startswith("[") else address

    @classmethod
    def lanes(
        cls,
        local_host: str,
        served: tuple[str, int],
        setting: object,
        host: LaneProbes,
        budget: Callable[[float], tuple[int, int | None]],
    ) -> tuple[list[dict[str, Any]], list[str]]:
        """This machine's lane and every usable replica's.

        Args:
            local_host: This machine's model server, as configured.
            served: What it serves: `(model id, context)`.
            setting: The run's `nodes` setting (see `wanted`).
            host: The probes (`NightShiftHost` or a test's stand-in): `served_model`, `metrics`.
            budget: `(kv_pool) -> (parallel, context limit or None)` for one server.

        Returns:
            Tuple[List[Dict[str, Any]], List[str]]: The lanes, this machine's first, each with
            `name`, `node`, `host`, `kv_pool`, `parallel` and `budget`; and a note per paired
            node that was left out, saying why.
        """
        metrics = host.metrics(local_host) or {}
        kv_pool = metrics.get("kv_pool", 0.0)
        parallel, limit = budget(kv_pool)
        lanes = [
            {
                "name": "this machine",
                "node": None,
                "host": local_host,
                "kv_pool": kv_pool,
                "parallel": parallel,
                "budget": limit,
            }
        ]
        wanted = cls.wanted(setting)
        if wanted == []:
            return lanes, []
        if DoorNodeList.in_use():
            return lanes, [THROUGH_THE_PRIMARY]
        notes: list[str] = []
        paired = NodePairing.paired()
        if wanted is not None:
            names = {record.get("name", "").lower() for record in paired}
            for name in wanted:
                if name.lower() not in names:
                    notes.append(
                        f"{name}: not a paired node (`ragon-admin node add {name}`), so not used."
                    )
            paired = [
                record
                for record in paired
                if record.get("name", "").lower() in {n.lower() for n in wanted}
            ]
        mine = NodeIdentity.read()
        for record in paired:
            if mine and record.get("node") == mine:
                continue
            lane, note = cls._replica(record, served, host, budget)
            if lane is not None:
                lanes.append(lane)
            elif note is not None:
                notes.append(note)
        return lanes, notes

    @classmethod
    def _replica(
        cls,
        record: dict[str, Any],
        served: tuple[str, int],
        host: LaneProbes,
        budget: Callable[[float], tuple[int, int | None]],
    ) -> tuple[dict[str, Any] | None, str | None]:
        """Checks one paired record: the lane it gives, or the note saying it was left out.

        Args:
            record: The paired node's record.
            served: What this machine's server serves: `(model id, context)`.
            host: The probes (`NightShiftHost` or a test's stand-in).
            budget: `(kv_pool) -> (parallel, context limit or None)` for one server.

        Returns:
            Tuple[Optional[Dict[str, Any]], Optional[str]]: The lane when the node counts as a
            replica, else the note saying why it was left out.
        """
        name = record.get("name") or record["node"]
        # Where the node is now, never where it was: its lease may have moved (NodePairing.resolve).
        address = NodePairing.resolve(record)
        if address is None:
            return None, (
                f"{name}: is not on the network (no node answering a browse carries its id), "
                f"so its model server was not used."
            )
        info = cls.info(record)
        if info is None:
            return None, (
                f"{name}: did not answer over the pairing, so its model server was not used."
            )
        if info.get("runner"):
            return None, (
                f"{name}: {info['runner']} is in progress there, so its model server was not used."
            )
        port = info.get("model_port") or DEFAULT_MODEL_PORT
        url = f"http://{cls.url_host(address)}:{port}"
        theirs = host.served_model(url)
        if theirs is None or theirs[0] != served[0]:
            reason = (
                f"its model server at {url} is not answering"
                if theirs is None
                else f"serves {theirs[0]}, not {served[0]}; a run measures one model"
            )
            return None, f"{name}: {reason}, so it was not used."
        their_status = host.node_status(url) or {}
        their_pool = their_status.get("kv_pool_tokens")
        if their_pool is None:
            return (
                None,
                f"{name}: its KV capacity is unavailable, so its model server was not used.",
            )
        their_parallel, their_limit = budget(their_pool)
        return (
            {
                "name": name,
                "node": record["node"],
                "host": url,
                "kv_pool": their_pool,
                "parallel": their_parallel,
                "budget": their_limit,
            },
            None,
        )

    @classmethod
    def describe(cls, lane: dict[str, Any]) -> str:
        """Args: lane: A lane.

        Returns:
            str: One line for a run's notes about a replica lane.
        """
        pool = (
            f"KV pool {int(lane['kv_pool'])} tokens" if lane.get("kv_pool") else "KV pool unknown"
        )
        limit = f", each compacting at {lane['budget']} tokens" if lane.get("budget") else ""
        return (
            f"Also using {lane['name']}'s model server ({lane['host']}, {pool}): up to "
            f"{lane['parallel']} task(s) there{limit}. The tasks run on this machine."
        )
