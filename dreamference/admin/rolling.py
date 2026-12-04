"""Admin mode rolling update and roll back of the signed binary release (row A38).

`update.roll` updates the nodes one at a time. Each node is updated with `ragon update`, then
checked, before the next one is touched; the primary is always last, so the node that serves the
admin is the one that changes when every other node has already proved the release. The first node
whose update or check fails stops the roll: the nodes after it are left as they were, and the
nodes already changed stay listed, so `update.rollback` can return them.

`update.rollback` puts each node back on the release it ran before, which `ragon update` keeps on
the node (`ragon-rs/src/update.rs`, `--rollback`), so nothing is downloaded. It runs in reverse
order of the roll (the primary first, the node that changed first last) and carries on past a node
that fails, because the aim is to bring back as many nodes as it can. What it covers is the
binary release only; the Python package and system parts of a full update are a manual step
(spec 7.7, open question 9).

The wire is a `FleetTransport` the primary hands in; each node's change lock is taken for that
node's step only, as in `fleet.py`. Two hops run on a node: `update.run` (inputs `rollback` for
`ragon update --rollback`, answer `ok`, `summary`, `old`, `new`) and `update.check` (answer `ok`,
`installed`). Nothing here opens a connection.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping, Sequence
from typing import Any, Final

from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.admin.fleet_transport import FleetTransport

UPDATE_RUN: Final[str] = "update.run"
UPDATE_CHECK: Final[str] = "update.check"

TEXT: Final[dict[str, str]] = {
    "no_nodes": "No node to update.",
    "stage": "{verb} {node} ({index} of {total})",
    "busy": "{holder} is running {running} on this node since {since}",
    "run_failed": "The update failed on this node",
    "check_failed": "The node was updated but its check failed",
    "check_wrong": "The node was updated but reports {installed}, not {new}",
    "node_ok": "{old} to {new}, check passed",
    "node_unchanged": "Already on {new}, check passed",
    "back_ok": "Back on {installed}",
    "back_failed": "The roll back failed on this node",
    "back_wrong": "The node reports {installed}, not {expected}, after the roll back",
    "roll_done": "Updated {done} of {total} nodes",
    "roll_stopped": "Stopped at {node}: {done} of {total} nodes updated, {left} left as they were",
    "back_done": "Rolled back {done} of {total} nodes",
    "back_partial": "Rolled back {done} of {total} nodes; {failed} still need attention",
}


class RollingUpdate:
    """The rolling update and its roll back; stateless, every method a classmethod."""

    @classmethod
    def order(cls, nodes: Sequence[str], primary: str | None) -> list[str]:
        """Puts the nodes in update order: the given order, the primary last.

        Args:
            nodes: The selected node ids.
            primary: The primary's id, when it is one of them.

        Returns:
            list[str]: The nodes without duplicates, `primary` moved to the end.
        """
        seen: dict[str, None] = dict.fromkeys(nodes)
        if primary in seen:
            del seen[primary]
            return [*seen, primary]
        return list(seen)

    @classmethod
    def _hop(
        cls, transport: FleetTransport, node: str, action: str, inputs: Mapping[str, Any]
    ) -> Mapping[str, Any]:
        """Runs one hop on the node under its change lock when it changes something."""
        if action == UPDATE_CHECK:
            return transport.run(node, action, inputs)
        with transport.lock(node, action):
            return transport.run(node, action, inputs)

    @classmethod
    def _update_node(cls, transport: FleetTransport, node: str) -> dict[str, Any]:
        """Updates one node and checks it; every failure ends as this node's line."""
        line: dict[str, Any] = {"node": node, "ok": False, "changed": False}
        try:
            answer = cls._hop(transport, node, UPDATE_RUN, {})
        except FleetBusyError as error:
            line["summary"] = TEXT["busy"].format(
                holder=error.holder, running=error.running, since=error.since
            )
            line["busy"] = True
            return line
        except Exception as error:  # noqa: BLE001 - one node's failure ends the roll, as a line
            line["summary"] = f"{TEXT['run_failed']} ({type(error).__name__})"
            return line
        old, new = answer.get("old"), answer.get("new")
        line.update({"old": old, "new": new})
        if not answer.get("ok", False):
            line["summary"] = str(answer.get("summary") or TEXT["run_failed"])
            return line
        # Binaries were replaced from here on: a failed check leaves the node listed as changed.
        line["changed"] = old != new
        try:
            check = cls._hop(transport, node, UPDATE_CHECK, {})
        except Exception as error:  # noqa: BLE001
            line["summary"] = f"{TEXT['check_failed']} ({type(error).__name__})"
            return line
        installed = check.get("installed")
        line["check"] = bool(check.get("ok", False))
        if not check.get("ok", False):
            line["summary"] = TEXT["check_failed"]
        elif new is not None and installed != new:
            line["summary"] = TEXT["check_wrong"].format(installed=installed, new=new)
            line["check"] = False
        else:
            line["ok"] = True
            key = "node_ok" if line["changed"] else "node_unchanged"
            line["summary"] = TEXT[key].format(old=old, new=new)
        return line

    @classmethod
    def roll(
        cls,
        inputs: Mapping[str, Any],
        transport: FleetTransport,
        *,
        nodes: Sequence[str],
        primary: str | None = None,
        progress: Callable[[int | None, str], None] | None = None,
        log: Callable[[str], None] | None = None,
    ) -> dict[str, Any]:
        """Updates the nodes one at a time, the primary last, and stops at the first failure.

        Args:
            inputs: The `update.roll` inputs; `nodes` there selects, default every node.
            transport: The primary's wire.
            nodes: Every node id the caller knows, used when `inputs` selects none.
            primary: The primary's id.
            progress: The job's progress hook.
            log: The job's log hook; gets one line per node.

        Returns:
            dict[str, Any]: `{"ok", "summary", "nodes", "changed", "stopped_at", "left"}`.
            `changed` lists, in roll order, the nodes whose release changed (a node that failed its
            check is among them); hand it to `rollback`. `left` are the nodes not touched.
        """
        chosen = cls.order(inputs.get("nodes") or nodes, primary)
        if not chosen:
            return {
                "ok": False,
                "summary": TEXT["no_nodes"],
                "nodes": [],
                "changed": [],
                "stopped_at": None,
                "left": [],
            }
        lines: list[dict[str, Any]] = []
        stopped: str | None = None
        for index, node in enumerate(chosen, start=1):
            if progress is not None:
                stage = TEXT["stage"].format(
                    verb="Updating", node=node, index=index, total=len(chosen)
                )
                progress(100 * (index - 1) // len(chosen), stage)
            line = cls._update_node(transport, node)
            lines.append(line)
            if log is not None:
                log(f"{node}: {'ok' if line['ok'] else 'failed'}: {line['summary']}")
            if not line["ok"]:
                stopped = node
                break
        left = chosen[len(lines) :]
        done = sum(1 for line in lines if line["ok"])
        if stopped is None:
            summary = TEXT["roll_done"].format(done=done, total=len(chosen))
        else:
            summary = TEXT["roll_stopped"].format(
                node=stopped, done=done, total=len(chosen), left=len(left)
            )
        return {
            "ok": stopped is None,
            "summary": summary,
            "nodes": lines,
            "changed": [line["node"] for line in lines if line["changed"]],
            "stopped_at": stopped,
            "left": left,
        }

    @classmethod
    def _back_node(
        cls, transport: FleetTransport, node: str, expected: str | None
    ) -> dict[str, Any]:
        """Puts one node back on its kept release and checks the version it reports."""
        line: dict[str, Any] = {"node": node, "ok": False}
        try:
            answer = cls._hop(transport, node, UPDATE_RUN, {"rollback": True})
        except FleetBusyError as error:
            line["summary"] = TEXT["busy"].format(
                holder=error.holder, running=error.running, since=error.since
            )
            line["busy"] = True
            return line
        except Exception as error:  # noqa: BLE001 - one node's failure must not stop the others
            line["summary"] = f"{TEXT['back_failed']} ({type(error).__name__})"
            return line
        if not answer.get("ok", False):
            line["summary"] = str(answer.get("summary") or TEXT["back_failed"])
            return line
        try:
            check = cls._hop(transport, node, UPDATE_CHECK, {})
        except Exception as error:  # noqa: BLE001
            line["summary"] = f"{TEXT['check_failed']} ({type(error).__name__})"
            return line
        installed = check.get("installed")
        if not check.get("ok", False):
            line["summary"] = TEXT["check_failed"]
        elif expected is not None and installed != expected:
            line["summary"] = TEXT["back_wrong"].format(installed=installed, expected=expected)
        else:
            line["ok"] = True
            line["summary"] = TEXT["back_ok"].format(installed=installed)
        return line

    @classmethod
    def rollback(
        cls,
        inputs: Mapping[str, Any],
        transport: FleetTransport,
        *,
        last_changed: Sequence[str] = (),
        was: Mapping[str, str] | None = None,
        primary: str | None = None,
        **hooks: Callable[..., Any],
    ) -> dict[str, Any]:
        """Returns nodes to the release they ran before, in reverse order of the roll.

        Args:
            inputs: The `update.rollback` inputs; `nodes` there selects, default `last_changed`.
            transport: The primary's wire.
            last_changed: The nodes the last roll changed, in its order (`roll`'s `changed`).
            was: Each node's version before that roll, to check against, when known.
            primary: The primary's id.
            hooks: `progress` (the job's progress hook) and `log` (one line per node).

        Returns:
            dict[str, Any]: `{"ok", "summary", "nodes"}`, one line per node in the order done.
        """
        progress, log = hooks.get("progress"), hooks.get("log")
        chosen = list(reversed(cls.order(inputs.get("nodes") or last_changed, primary)))
        if not chosen:
            return {"ok": False, "summary": TEXT["no_nodes"], "nodes": []}
        lines: list[dict[str, Any]] = []
        for index, node in enumerate(chosen, start=1):
            if progress is not None:
                stage = TEXT["stage"].format(
                    verb="Rolling back", node=node, index=index, total=len(chosen)
                )
                progress(100 * (index - 1) // len(chosen), stage)
            line = cls._back_node(transport, node, (was or {}).get(node))
            lines.append(line)
            if log is not None:
                log(f"{node}: {'ok' if line['ok'] else 'failed'}: {line['summary']}")
        done = sum(1 for line in lines if line["ok"])
        failed = len(lines) - done
        if failed:
            summary = TEXT["back_partial"].format(done=done, total=len(lines), failed=failed)
        else:
            summary = TEXT["back_done"].format(done=done, total=len(lines))
        return {"ok": not failed, "summary": summary, "nodes": lines}
