"""Admin mode Nodes page: the cluster's nodes, their drains and the caps (FRONTDOOR R42, R54, R55).

`fleet.nodes` joins five sources, each with one owner: the pairings (which nodes there are), the
removals that are not finished (`node/removed_nodes.py`, R44), the primary's list of its nodes
(`node/door_node_list.py`: what their self-tests found), the states the running gate wrote
(`group_endpoint/pool_state.py`) and Admin's settings (`GateSettings`). The writes go to those
settings, which the gate reads before each request. The keys and words of the answer are in
`contracts/admin-api/nodes-page.json`, which the page's tests use too.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from datetime import UTC, datetime
from typing import Any, Final

from dreamference.admin.accounts import AdminAccounts
from dreamference.node.door_node_list import DoorNodeList, Row
from dreamference.node.group_endpoint import node_state
from dreamference.node.group_endpoint.door_nodes import DoorNode, read_door_nodes
from dreamference.node.group_endpoint.placement import DEFAULT_USER_SESSIONS
from dreamference.node.group_endpoint.pool_state import PoolState
from dreamference.node.key_accounts import NODE, STEPS
from dreamference.node.node_health_view import NodeHealthView
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.old_way_nodes import OldWayNodes
from dreamference.node.removed_nodes import READ, REASON, RemovedNodes
from dreamference.vllm_server.model_gate_settings import GateSettings

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]

FLEET_NODES: Final[str] = "fleet.nodes"
FLEET_CAP_SET: Final[str] = "fleet.cap.set"
FLEET_USER_CAP_SET: Final[str] = "fleet.user-cap.set"
NODE_DRAIN: Final[str] = "node.drain"
NODE_UNDRAIN: Final[str] = "node.undrain"
# The command `ragon-admin node upgrade` carries this one out.
NODE_UPGRADE: Final[str] = "node.upgrade"
# The gate says nothing about the node: it is stopped, or it has no nodes to look after.
UNKNOWN: Final[str] = "unknown"
# The node is removed, but has not confirmed that it deleted the cluster's secrets.
UNPAIRED: Final[str] = "unpaired"
# An older release paired the node, and it works as it did there until the admin pairs it (R57).
OLD_WAY: Final[str] = "old-way"
NO_PRIMARY_ID: Final[str] = "no-primary-id"

# English source of every sentence the page shows.
TEXT: Final[dict[str, str]] = {
    "primary_only": "The nodes are managed on the primary node only.",
    "unknown_node": "This cluster has no such node.",
    "drain_primary": "The primary cannot be drained. Turn maintenance on instead.",
    "drained": "{name} gets no new requests. Its current answers finish.",
    "undrained": "{name} takes requests again once it is ready.",
    "cap_set": "{name} runs at most {cap} requests at once.",
    "cap_cleared": "{name} has its measured cap again.",
    "user_cap_set": "A user runs at most {cap} sessions at once.",
    "user_cap_cleared": "A user runs at most {cap} sessions at once, the default.",
    "no_user_cap": "The sessions of a user have no cap while the cluster has no nodes.",
    "nodes": "{count} node(s)",
    "no_state": "The primary's model server does not report the state of the nodes now.",
}
# Why a node is not Ready, or what its last failure was, where the list has no sentence for it.
REASONS: Final[dict[str, str]] = {
    "unreachable": "The node does not answer.",
    "lost": "The connection to the node ended before its answer did.",
    "stalled": "The node stopped in the middle of an answer.",
    "node-error": "The node answered a request with a server error.",
    "not-a-report": "The node's report could not be read.",
    "unhealthy": "The node's model server does not answer.",
    "loading": "The node is loading its model.",
    "refused": "The node or the primary refused the other's certificate.",
    "node-expired": "The node's certificate has expired.",
    "node-revoked": "The node's certificate was revoked.",
    "primary-expired": "The primary's certificate has expired.",
    "primary-missing": "The primary's certificate is missing.",
    "unchecked": "The node was not checked yet.",
    "version": "The node runs another version of Ragon than the primary.",
    "model": "The node serves another model than the primary.",
    "build": "The node serves another build of the model than the primary.",
    "generation": "The node's answer to the self-test was wrong.",
    "speed": "The node is much slower than its hardware should be.",
    NO_PRIMARY_ID: "The node's old pairing does not name this primary. Add the node again.",
    "operator": "The node is in maintenance.",
    "bench": "A benchmark holds the node.",
    "night": "Night Shift holds the node.",
    "gpu-lock": "Another job holds the node's GPU.",
}


class FleetNodes:
    """The handlers of the Nodes page."""

    @classmethod
    def runner_handlers(cls) -> dict[str, Handler]:
        """Catalogue action IDs handled by this module."""
        return {
            FLEET_NODES: cls.show,
            FLEET_CAP_SET: cls.cap_set,
            FLEET_USER_CAP_SET: cls.user_cap_set,
            NODE_DRAIN: lambda inputs: cls._drain(inputs, True),
            NODE_UNDRAIN: lambda inputs: cls._drain(inputs, False),
        }

    @staticmethod
    def _refused(message: str, code: str = "inputs") -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        return AdminRunner._refused(message, refused=code)

    # ---- the table --------------------------------------------------------------------------

    @classmethod
    def show(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.nodes`: one row for the primary and one for each paired node."""
        del inputs
        if not AdminAccounts().owns_primary():
            return cls._refused(TEXT["primary_only"], code="ownership")
        settings = GateSettings()
        try:
            saved = settings.read()
            listed = DoorNodeList.rows()
        except (OSError, ValueError) as error:
            return cls._refused(str(error))
        told = PoolState(settings.gate_dir)
        live = told.fresh() or {"primary": "", "nodes": {}}
        failed = told.errors()  # also of a gate that has stopped: they stay the last ones
        judged = read_door_nodes(settings.gate_dir) or {}
        rows = [cls._own_row(live, saved["nodes"], failed)]
        health = NodeHealthView.read()  # the primary judges its paired nodes, not itself
        for record in NodePairing.paired():
            node = str(record["node"])
            if OldWayNodes.waits(record):  # the gate gives it nothing, so there is nothing to tell
                add = OldWayNodes.add_command(record)
                waits = {"state": OLD_WAY, "reason": NO_PRIMARY_ID if add else ""}
                row = cls._row(node, str(record["name"]), waits, {})
                rows.append({**row, "addCommand": add})
                continue
            seen = live["nodes"].get(node)
            row = cls._row(node, str(record["name"]), seen, saved["nodes"].get(node, {}))
            row["lastError"] = cls._failure(failed.get(node))
            cls._add_verdict(row, listed.get(node, {}), judged.get(node), seen is None)
            if health is not None:
                row["health"] = health.get(node) or NodeHealthView.unknown()
            rows.append(row)
        rows += cls._removed_rows({row["id"] for row in rows})
        return {
            "summary": TEXT["nodes"].format(count=len(rows)),
            "fields": {
                "userCap": cls._user_cap(saved["user_cap"], saved, listed),
                "userCapDefault": cls._user_cap(None, saved, listed),
                "nodes": rows,
            },
        }

    @staticmethod
    def _user_cap(
        own: int | None, saved: Mapping[str, Any], listed: Mapping[str, Row]
    ) -> int | None:
        """The cap on a user's sessions that counts now; None while the gate schedules nothing.

        That is a primary without nodes on which Admin saved no cap (`FrontDoor.active`); a cap
        left over from a removed node does not count.
        """
        live = PoolState(GateSettings().gate_dir).fresh() or {"primary": ""}
        primary = NodeIdentity.read() or str(live["primary"])
        schedules = listed or saved["nodes"].get(primary, {}).get("cap")
        return own or (DEFAULT_USER_SESSIONS if schedules else None)

    @classmethod
    def _removed_rows(cls, paired: set[str]) -> list[Row]:
        """The removed nodes that did not confirm that they deleted the cluster's secrets (R44)."""
        rows = []
        for removal in RemovedNodes.all():
            asked = NODE in removal[STEPS]  # every minute, until it confirms that it deleted them
            by_hand = "" if asked or removal.get(READ) else str(removal[REASON])
            by_hand = "; ".join(
                filter(None, [by_hand, *NodePairing.accounts_said(removal, removal)])
            )
            if removal["node"] in paired or not (asked or by_hand):
                continue
            gone = {"state": UNPAIRED, "reason": ""}
            row = cls._row(str(removal["node"]), removal["name"], gone, {})
            detail = by_hand[:1].upper() + by_hand[1:]
            rows.append({**row, "detail": detail, "secretsLeft": True})
        return rows

    @classmethod
    def _own_row(
        cls,
        live: Mapping[str, Any],
        saved: Mapping[str, Any],
        failed: Mapping[str, tuple[str, float]],
    ) -> Row:
        from dreamference import __version__
        from dreamference.vllm_server.model_gate import ModelGate

        own = NodeIdentity.read() or str(live["primary"])
        name = str(ModelGate.node_info().get("name") or own)
        row = cls._row(own, name, live["nodes"].get(live["primary"]), saved.get(own, {}))
        failure = cls._failure(failed.get(own) or failed.get(live["primary"]))
        return {
            **row,
            "primary": True,
            "drained": False,
            "version": __version__,
            "lastError": failure,
        }

    @classmethod
    def _failure(cls, last: tuple[str, float] | None) -> dict[str, str] | None:
        """What the page shows of the last failure that the gate wrote."""
        if last is None:
            return None
        return {"when": cls._when(last[1]), "text": REASONS.get(last[0], last[0])}

    @classmethod
    def _row(cls, node: str, name: str, seen: Row | None, saved: Mapping[str, Any]) -> Row:
        found = seen or {"state": UNKNOWN, "reason": ""}
        reason = str(found["reason"])
        return {
            "id": node,
            "name": name,
            "primary": False,
            "state": found["state"],
            "reason": reason,
            "detail": REASONS.get(reason, "") if seen else TEXT["no_state"],
            "drained": bool(saved.get("drain")),
            "version": found.get("version"),
            "sessions": found.get("sessions"),
            "seats": found.get("seats"),
            "cap": saved.get("cap"),
            "lastError": None,
            "secretsLeft": False,
            "addCommand": None,
            "health": None,
        }

    @classmethod
    def _add_verdict(cls, row: Row, listed: Row, judged: DoorNode | None, silent: bool) -> None:
        """Add what the self-test found, and the state it means while the gate is silent."""
        row["version"] = row["version"] or listed.get("version") or None
        problem, detail = str(listed.get("problem") or ""), str(listed.get("detail") or "")
        if silent and (judged is None or not judged.tested):
            held = judged is not None and judged.problem
            row["state"] = node_state.HELD_OUT if held else node_state.TESTING
            row["reason"] = held or ""
            row["detail"] = REASONS.get(row["reason"], "")
        held_for_it = row["state"] == node_state.HELD_OUT and problem == row["reason"]
        waits = row["state"] == node_state.TESTING and listed.get("waiting")
        if detail and (held_for_it or waits):
            row["detail"] = detail
        if problem and listed.get("tested_at"):
            found = {
                "when": cls._when(listed["tested_at"]),
                "text": detail or REASONS.get(problem, problem),
            }
            last = row["lastError"]
            if last is None or last["when"] <= found["when"]:  # UTC times, so they sort as text
                row["lastError"] = found

    @staticmethod
    def _when(seconds: float) -> str:
        return datetime.fromtimestamp(seconds, UTC).strftime("%Y-%m-%dT%H:%M:%SZ")

    # ---- what the admin saves ---------------------------------------------------------------

    @classmethod
    def _named(cls, node: str) -> tuple[str, bool] | None:
        """The name of a node of this cluster and whether it is the primary; None for another."""
        if node and node == NodeIdentity.read():
            return node, True
        names = [str(r["name"]) for r in NodePairing.paired() if r["node"] == node]
        return (names[0], False) if names else None

    @classmethod
    def _save(
        cls, change: Callable[[GateSettings], None], summary: str, **fields: object
    ) -> dict[str, Any]:
        settings = GateSettings()
        try:
            settings.set_aside_legacy()
            change(settings)
        except (OSError, ValueError) as error:
            return cls._refused(str(error))
        return {"ok": True, "summary": summary, "fields": {**fields, "changed": True}}

    @classmethod
    def _drain(cls, inputs: Mapping[str, Any], drain: bool) -> dict[str, Any]:
        """`node.drain` and `node.undrain`: the gate stops or starts giving a node requests (R43)."""
        if not AdminAccounts().owns_primary():
            return cls._refused(TEXT["primary_only"], code="ownership")
        node = str(inputs.get("name") or "")
        found = cls._named(node)
        if found is None:
            return cls._refused(TEXT["unknown_node"])
        name, primary = found
        if primary:
            return cls._refused(TEXT["drain_primary"])
        summary = TEXT["drained" if drain else "undrained"].format(name=name)
        return cls._save(lambda to: to.set_drain(node, drain), summary, node=node, drained=drain)

    @classmethod
    def cap_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.cap.set`: lowers how many requests a node runs at once (R55); no cap ends that."""
        if not AdminAccounts().owns_primary():
            return cls._refused(TEXT["primary_only"], code="ownership")
        node, cap = str(inputs.get("node") or ""), inputs.get("cap")
        found = cls._named(node)
        if found is None:
            return cls._refused(TEXT["unknown_node"])
        summary = TEXT["cap_cleared" if cap is None else "cap_set"].format(name=found[0], cap=cap)
        return cls._save(lambda to: to.set_node_cap(node, cap), summary, node=node, cap=cap)

    @classmethod
    def user_cap_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.user-cap.set`: the cap `K` on each user's sessions (R55); none is the default."""
        if not AdminAccounts().owns_primary():
            return cls._refused(TEXT["primary_only"], code="ownership")
        cap = inputs.get("cap")
        try:
            shown = cls._user_cap(cap, GateSettings().read(), DoorNodeList.rows())
        except (OSError, ValueError) as error:
            return cls._refused(str(error))
        word = "user_cap_set" if cap else "user_cap_cleared" if shown else "no_user_cap"
        summary = TEXT[word].format(cap=shown)
        return cls._save(lambda to: to.set_user_cap(cap), summary, userCap=shown)
