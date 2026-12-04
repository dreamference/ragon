"""The move-primary wizard (specs/DREAMFERENCE_RAGON_ADMIN_UI.md RQ-45.1, RQ-45.2; row A30).

The wizard is the job behind `node.primary` with `primaryId` on the primary. It moves the accounts,
the bridges and the role (and with it Admin mode) to the chosen secondary, makes every other node
and the old primary follow it, and moves the root helpers' ticket key with `primary-key set`
(§6.2 rule 2). Any failure rolls every change back.

Two halves live here. `run` is the primary's side: it only talks through the `FleetTransport` the
primary hands in (each node's change lock and the hop), so tests give it mocked nodes. `node_step`
is each node's side: the operations the hop carries to it (`move-primary.*`), touching only files
under the node's own home.

Who may still command a node decides the order and the roll back:

- Once a member's `primary-jwt.pub.pem` holds the new primary's key, the old primary's envelopes
  are refused there, so undoing that member goes through the new primary (`move-primary.relay`).
- Once a helper took `primary-key set`, only a ticket signed by the new key sets it back, so the
  new primary issues the tickets of the roll back.
- The new primary keeps trusting the old one until the last step (`seal`), so the old primary can
  undo it, and ask it to relay, up to the end.

Nothing is deleted on the old primary while the move lasts: every node keeps a private copy of
each file the move touches (`snapshot`), `restore` puts the copy back byte for byte (a file that
did not exist is removed), and `forget` deletes the copies once the move ended either way. No key
leaves the node it was made on; only the accounts cross, once, from the old primary to the new.
"""

from __future__ import annotations

import base64
import contextlib
import os
import re
import secrets
import shutil
import sqlite3
import tempfile
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Any, Final

from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.admin.fleet_transport import FleetTransport

ACTION: Final[str] = "node.primary"
PREFIX: Final[str] = "move-primary."
SNAPSHOT: Final[str] = PREFIX + "snapshot"
RESTORE: Final[str] = PREFIX + "restore"
FORGET: Final[str] = PREFIX + "forget"
ACCOUNTS_EXPORT: Final[str] = PREFIX + "accounts-export"
ACCOUNTS_TAKE: Final[str] = PREFIX + "accounts-take"
BRIDGES_STOP: Final[str] = PREFIX + "bridges-stop"
BRIDGES_START: Final[str] = PREFIX + "bridges-start"
TAKE: Final[str] = PREFIX + "take"
FOLLOW: Final[str] = PREFIX + "follow"
CHECK: Final[str] = PREFIX + "check"
TICKET: Final[str] = PREFIX + "ticket"
TICKET_KEY: Final[str] = PREFIX + "ticket-key"
SEAL: Final[str] = PREFIX + "seal"
RELAY: Final[str] = PREFIX + "relay"
NODE_STEPS: Final[tuple[str, ...]] = (
    SNAPSHOT,
    RESTORE,
    FORGET,
    ACCOUNTS_EXPORT,
    ACCOUNTS_TAKE,
    BRIDGES_STOP,
    BRIDGES_START,
    TAKE,
    FOLLOW,
    CHECK,
    TICKET,
    TICKET_KEY,
    SEAL,
    RELAY,
)
# Carried by the hop but run by code outside this module: stopping and starting the messenger
# bridges, and the new primary signing an envelope to a member (the web crate's hop).
NOT_HERE: Final[tuple[str, ...]] = (BRIDGES_STOP, BRIDGES_START, RELAY)

STEPS: Final[tuple[str, ...]] = (
    "check",
    "snapshot",
    "accounts",
    "bridges",
    "role",
    "members",
    "old-primary",
    "ticket-key",
    "verify",
    "seal",
)
TICKET_KEY_FILE: Final[str] = "admin-ticket"
TICKET_LABEL: Final[str] = "ticket-key"
STATE_DIR: Final[str] = ".local/state/dreamference/move-primary"
MOVE_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{16,64}")
NODE_ID: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")
PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_MODE: Final[int] = 0o600
PUBLIC_MODE: Final[int] = 0o644
MAX_ACCOUNTS_BYTES: Final[int] = 64 * 1024 * 1024
FILES: Final[tuple[str, ...]] = (
    "advertise",
    "primaryKey",
    "accounts",
    "signingKey",
    "ticketKey",
    "ticketPublic",
)

TEXT: Final[dict[str, str]] = {
    "no_target": "Choose the node that becomes the primary.",
    "own": "{node} is already the primary.",
    "not_listed": "{node} is not a node of this group.",
    "not_primary": "Only the primary can move the primary.",
    "unreachable": "{node} does not answer; every node must answer before the move.",
    "not_secondary": "{node} is not a secondary of this primary.",
    "update": "{node} runs an older version; update it before the move.",
    "busy": "{node} is busy: {holder} runs {running} since {since}.",
    "step_failed": "The move stopped at {step} on {node}: {reason}",
    "rolled_back": "Every change was rolled back; {old} is still the primary.",
    "not_rolled_back": "Not rolled back on {nodes}. Run the steps below at each of them.",
    "manual_restore": "On {node}: ragon-admin node primary {old}",
    "manual_seal": "On {node}: rm ~/.config/dreamference/primary-jwt.pub.pem",
    "unknown_seal": (
        "{new} is the primary and every node follows it, but {new} did not confirm its last step:"
        " it may still take orders from {old}. Nothing was rolled back."
    ),
    "manual_helper": "On {node}: sudo ragon-admin host root-helper install",
    "moved": "{new} is the primary now; every node follows it and {old} is a secondary.",
    "reconnect": "Open Admin mode on {new} to continue.",
    "no_ticket_key": "{node} has a root helper but this primary has no ticket key to move.",
    "not_wired": "This node cannot run {step} yet.",
    "unknown": "Unknown move step.",
    "bad_input": "A move step got an input it does not take.",
    "missing": "This node holds no copy for this move.",
    "follow_mismatch": "{node} does not follow {new}.",
    "done": "Done.",
}

JobFunction = Callable[..., Mapping[str, Any]]
Answer = dict[str, Any]


class MovePrimary:
    """The move-primary wizard: the primary's side (`run`) and each node's side (`node_step`)."""

    class StepError(Exception):
        """A step of the move that a node refused or did not answer."""

        def __init__(self, node: str, reason: str) -> None:
            """Keeps the node and the reason for the job's line."""
            super().__init__(f"{node}: {reason}")
            self.node = node
            self.reason = reason

    # ----- the primary's side [key]

    @classmethod
    def job(
        cls, transport: FleetTransport, nodes: Callable[[], Sequence[str]], own: str
    ) -> JobFunction:
        """The function `AdminJobs.execute` runs for a `node.primary` job with `primaryId`.

        Args:
            transport: The primary's wire: each node's change lock and the hop.
            nodes: The group's node ids, this node included, read when the job starts.
            own: This node's id (the current primary).

        Returns:
            JobFunction: `function(inputs, progress=..., log=...)`.
        """

        def function(
            inputs: Mapping[str, Any],
            progress: Callable[[int | None, str], None] | None = None,
            log: Callable[[str], None] | None = None,
        ) -> Mapping[str, Any]:
            return cls.run(inputs, transport, nodes(), own, progress=progress, log=log)

        return function

    @classmethod
    def run(
        cls,
        inputs: Mapping[str, Any],
        transport: FleetTransport,
        nodes: Sequence[str],
        own: str,
        progress: Callable[[int | None, str], None] | None = None,
        log: Callable[[str], None] | None = None,
    ) -> Answer:
        """Moves the primary from `own` to `inputs["primaryId"]`, or rolls every change back.

        Args:
            inputs: `{"primaryId": <node id>}`.
            transport: The primary's wire.
            nodes: Every node of the group, this one included.
            own: This node's id; it must be the primary.
            progress: Called with (percent, step) as the steps go.
            log: Called with one line per step and per roll back.

        Returns:
            Answer: `{"ok", "summary", "primary", "steps", "manual"}`; `manual` lists the
            commands left for a node the roll back could not reach.
        """
        target = str(inputs.get("primaryId") or "")
        group = list(dict.fromkeys(nodes))
        refusal = cls.refusal(target, own, group)
        if refusal:
            return cls.answer(ok=False, summary=refusal, primary=own)
        move: dict[str, Any] = {
            "id": secrets.token_hex(16),
            "own": own,
            "target": target,
            "members": [node for node in group if node not in (own, target)],
            "via": dict.fromkeys(group, own),
            "undo": [],
            "forgotten": [],
            "lines": [],
            "manual": [],
            "transport": transport,
            "log": log or (lambda _line: None),
        }
        with contextlib.ExitStack() as locks:
            for node in [own, target, *move["members"]]:
                try:
                    locks.enter_context(transport.lock(node, ACTION))
                except FleetBusyError as error:
                    return cls.answer(
                        ok=False,
                        summary=TEXT["busy"].format(
                            node=node, holder=error.holder, running=error.running, since=error.since
                        ),
                        primary=own,
                    )
            return cls.steps(move, progress)

    @classmethod
    def refusal(cls, target: str, own: str, group: Sequence[str]) -> str | None:
        """Why the move cannot start, from its inputs alone; None when it may."""
        if not target:
            return TEXT["no_target"]
        if target == own:
            return TEXT["own"].format(node=target)
        if target not in group or own not in group:
            return TEXT["not_listed"].format(node=target)
        return None

    @classmethod
    def steps(
        cls, move: dict[str, Any], progress: Callable[[int | None, str], None] | None
    ) -> Answer:
        """Runs the steps in order; the first failure rolls back what the earlier ones changed."""
        handlers: dict[str, Callable[[dict[str, Any]], None]] = {
            "check": cls.step_check,
            "snapshot": cls.step_snapshot,
            "accounts": cls.step_accounts,
            "bridges": cls.step_bridges,
            "role": cls.step_role,
            "members": cls.step_members,
            "old-primary": cls.step_old_primary,
            "ticket-key": cls.step_ticket_key,
            "verify": cls.step_verify,
            "seal": cls.step_seal,
        }
        for index, name in enumerate(STEPS):
            if progress is not None:
                progress(int(100 * index / len(STEPS)), name)
            try:
                handlers[name](move)
            except MovePrimary.StepError as failure:
                summary = TEXT["step_failed"].format(
                    step=name, node=failure.node, reason=failure.reason
                )
                move["log"](summary)
                move["lines"].append({"step": name, "ok": False, "summary": summary})
                if move.get("unknown"):
                    return cls.unknown(move, summary)
                left = cls.roll_back(move)
                cls.forget(move)
                tail = (
                    TEXT["not_rolled_back"].format(nodes=", ".join(left))
                    if left
                    else TEXT["rolled_back"].format(old=move["own"])
                )
                return cls.answer(
                    ok=False,
                    summary=f"{summary} {tail}",
                    primary=move["own"],
                    steps=move["lines"],
                    manual=move["manual"],
                )
            move["lines"].append({"step": name, "ok": True, "summary": TEXT["done"]})
            move["log"](f"{name}: ok")
        cls.forget(move)
        if progress is not None:
            progress(100, "done")
        summary = TEXT["moved"].format(new=move["target"], old=move["own"])
        return cls.answer(
            ok=True,
            summary=f"{summary} {TEXT['reconnect'].format(new=move['target'])}",
            primary=move["target"],
            steps=move["lines"],
            manual=move["manual"],
        )

    @classmethod
    def unknown(cls, move: dict[str, Any], summary: str) -> Answer:
        """The seal's answer was lost and the new primary does not answer: no roll back.

        Every other change is done (the new primary is the only primary, every node follows it),
        so rolling back could leave two primaries; the admin finishes the last step by hand.
        """
        new, old = move["target"], move["own"]
        cls.forget(move)
        line = TEXT["manual_seal"].format(node=new)
        move["manual"].append(line)
        return cls.answer(
            ok=False,
            summary=f"{summary} {TEXT['unknown_seal'].format(new=new, old=old)}",
            primary=new,
            steps=move["lines"],
            manual=move["manual"],
        )

    @staticmethod
    def answer(
        *,
        ok: bool,
        summary: str,
        primary: str,
        steps: list[dict[str, Any]] | None = None,
        manual: list[str] | None = None,
    ) -> Answer:
        """The job's result."""
        return {
            "ok": ok,
            "summary": summary,
            "primary": primary,
            "steps": steps or [],
            "manual": manual or [],
        }

    @classmethod
    def ask(
        cls, move: dict[str, Any], node: str, step: str, inputs: Mapping[str, Any] | None = None
    ) -> Answer:
        """One node step, signed by whoever that node trusts now; a refusal raises.

        A node that follows the new primary refuses the old one's envelopes, so its step goes to
        the new primary, which carries it on with its own signature (`move-primary.relay`).

        Raises:
            StepError: The node refused, failed or did not answer.
        """
        transport: FleetTransport = move["transport"]
        body = dict(inputs or {})
        try:
            if move["via"][node] == move["own"]:
                answer = dict(transport.run(node, step, body))
            else:
                relay = {"node": node, "action": step, "inputs": body}
                answer = dict(transport.run(move["via"][node], RELAY, relay))
        except Exception as error:
            raise cls.StepError(node, type(error).__name__) from error
        if not answer.get("ok"):
            raise cls.StepError(node, str(answer.get("summary") or TEXT["unknown"]))
        return answer

    @classmethod
    def undo(
        cls, move: dict[str, Any], label: str, node: str, action: Callable[[], object]
    ) -> None:
        """Records how to take back a change that just happened on `node`."""
        move["undo"].append((label, node, action))

    @classmethod
    def restore_later(cls, move: dict[str, Any], node: str) -> None:
        """Records the node's own restore of its copy, through whoever it trusts at undo time.

        A step whose answer was lost may have changed the node anyway, so a refused restore is
        tried once more by the other route (the old primary directly, or the new one's relay).
        After a restore the node trusts the old primary again.
        """

        def restore() -> None:
            own, target = move["own"], move["target"]
            step, inputs = RESTORE, {"move": move["id"]}
            if node in move["forgotten"]:  # its copies are gone: it pins the old primary again
                step, inputs = FOLLOW, {"primaryId": own, "jwtKey": move["own_key"]}
            routes = [move["via"][node]]
            if node not in (own, target):
                routes.append(target if routes[0] == own else own)
            for attempt, route in enumerate(routes, start=1):
                move["via"][node] = route
                try:
                    cls.ask(move, node, step, inputs)
                except MovePrimary.StepError:
                    if attempt == len(routes):
                        raise
                else:
                    break
            move["via"][node] = own

        cls.undo(move, "restore", node, restore)

    @classmethod
    def roll_back(cls, move: dict[str, Any]) -> list[str]:
        """Takes back every recorded change, newest first; the nodes it could not reach.

        A node that could not be restored gets the manual step to pin the old primary again, and
        one whose helper could not be set back gets `sudo ragon-admin host root-helper install`.
        """
        left: list[str] = []
        for label, node, action in reversed(move["undo"]):
            try:
                action()
            except MovePrimary.StepError as failure:
                move["log"](f"roll back {label} on {node}: {failure.reason}")
                key = "manual_helper" if label == TICKET_LABEL else "manual_restore"
                line = TEXT[key].format(node=node, old=move["own"])
                if line not in move["manual"]:
                    move["manual"].append(line)
                if node not in left:
                    left.append(node)
            else:
                move["log"](f"roll back {label} on {node}: ok")
        return left

    @classmethod
    def forget(cls, move: dict[str, Any]) -> None:
        """Deletes every node's copies once the move ended; best effort, a copy left is private."""
        for node in move.get("snapped", []):
            if move.get("sealed") and (node == move["target"] or node in move["forgotten"]):
                continue  # deleted before the seal, or by the new primary as it sealed
            with contextlib.suppress(MovePrimary.StepError):
                cls.ask(move, node, FORGET, {"move": move["id"]})

    # ----- the steps, in order

    @classmethod
    def step_check(cls, move: dict[str, Any]) -> None:
        """Changes nothing: every node answers, and each secondary follows this primary."""
        for node in [move["own"], move["target"], *move["members"]]:
            answer = cls.ask(move, node, CHECK, {"primaryId": move["own"]})
            if node == move["own"] and not answer.get("primary"):
                raise cls.StepError(node, TEXT["not_primary"])
            if node != move["own"] and answer.get("follows") != move["own"]:
                raise cls.StepError(node, TEXT["not_secondary"].format(node=node))
            if node == move["own"]:
                move["helper_key"] = answer.get("ticketKey") or ""
                move["own_key"] = answer.get("jwtKey") or ""
            if answer.get("helper"):
                move.setdefault("helpers", []).append(node)

    @classmethod
    def step_snapshot(cls, move: dict[str, Any]) -> None:
        """Each node keeps a private copy of every file the move touches."""
        move["snapped"] = []
        for node in [move["own"], move["target"], *move["members"]]:
            move["snapped"].append(node)  # a lost answer may still have left copies
            cls.ask(move, node, SNAPSHOT, {"move": move["id"]})

    @classmethod
    def step_accounts(cls, move: dict[str, Any]) -> None:
        """The accounts go from the old primary to the new one."""
        accounts = cls.ask(move, move["own"], ACCOUNTS_EXPORT).get("accounts", "")
        cls.restore_later(move, move["target"])
        cls.ask(move, move["target"], ACCOUNTS_TAKE, {"accounts": accounts})

    @classmethod
    def step_bridges(cls, move: dict[str, Any]) -> None:
        """The old primary stops its bridges; the new one starts the same ones."""
        cls.undo(
            move,
            "bridges",
            move["own"],
            lambda: cls.ask(move, move["own"], BRIDGES_START, {"move": move["id"]}),
        )
        running = cls.ask(move, move["own"], BRIDGES_STOP, {"move": move["id"]}).get("bridges", [])
        if not running:
            return
        cls.undo(
            move,
            "bridges",
            move["target"],
            lambda: cls.ask(move, move["target"], BRIDGES_STOP, {"bridges": running}),
        )
        cls.ask(move, move["target"], BRIDGES_START, {"bridges": running})

    @classmethod
    def step_role(cls, move: dict[str, Any]) -> None:
        """The new node takes the role; its JWT key and ticket key are what the others pin."""
        cls.restore_later(move, move["target"])
        answer = cls.ask(move, move["target"], TAKE)
        move["jwt_key"] = str(answer.get("jwtKey") or "")
        move["ticket_key"] = str(answer.get("ticketKey") or "")

    @classmethod
    def follow(cls, move: dict[str, Any], node: str) -> None:
        """One node pins the new primary and its key, then shows that it follows it."""
        inputs = {"primaryId": move["target"], "jwtKey": move["jwt_key"]}
        cls.restore_later(move, node)
        cls.ask(move, node, FOLLOW, inputs)
        if node != move["own"]:
            move["via"][node] = move["target"]
        answer = cls.ask(move, node, CHECK, inputs)
        if answer.get("follows") != move["target"] or not answer.get("keyMatches"):
            raise cls.StepError(node, TEXT["follow_mismatch"].format(node=node, new=move["target"]))

    @classmethod
    def step_members(cls, move: dict[str, Any]) -> None:
        """Every other secondary follows the new primary."""
        for node in move["members"]:
            cls.follow(move, node)

    @classmethod
    def step_old_primary(cls, move: dict[str, Any]) -> None:
        """The old primary becomes a secondary of the new one (run locally, so it stays reachable)."""
        cls.follow(move, move["own"])

    @classmethod
    def step_ticket_key(cls, move: dict[str, Any]) -> None:
        """Every root helper pins the new primary's ticket key, with a ticket signed by the old one.

        Setting one back needs a ticket signed by the new key, so the roll back asks the new
        primary for it.
        """
        helpers = move.get("helpers", [])
        if helpers and not (move.get("helper_key") and move.get("ticket_key")):
            raise cls.StepError(move["own"], TEXT["no_ticket_key"].format(node=helpers[0]))
        for node in helpers:
            key = move["ticket_key"]
            ticket = cls.ask(move, move["own"], TICKET, {"node": node, "key": key})["ticket"]

            def back(node: str = node) -> None:
                # Signed by the new key if the helper took it, else by the old one (a lost answer
                # and a refusal look the same from here).
                old = move["helper_key"]
                try:
                    ticket = cls.ask(move, move["target"], TICKET, {"node": node, "key": old})
                    cls.ask(move, node, TICKET_KEY, {"key": old, "ticket": ticket["ticket"]})
                except MovePrimary.StepError:
                    ticket = cls.ask(move, move["own"], TICKET, {"node": node, "key": old})
                    cls.ask(move, node, TICKET_KEY, {"key": old, "ticket": ticket["ticket"]})

            cls.undo(move, TICKET_LABEL, node, back)
            cls.ask(move, node, TICKET_KEY, {"key": key, "ticket": ticket})

    @classmethod
    def step_verify(cls, move: dict[str, Any]) -> None:
        """Every secondary, the old primary included, follows the new primary (RQ-45.2)."""
        inputs = {"primaryId": move["target"], "jwtKey": move["jwt_key"]}
        for node in [*move["members"], move["own"]]:
            answer = cls.ask(move, node, CHECK, inputs)
            if answer.get("follows") != move["target"] or not answer.get("keyMatches"):
                raise cls.StepError(
                    node, TEXT["follow_mismatch"].format(node=node, new=move["target"])
                )
        if not cls.ask(move, move["target"], CHECK, inputs).get("primary"):
            raise cls.StepError(move["target"], TEXT["not_primary"])

    @classmethod
    def step_seal(cls, move: dict[str, Any]) -> None:
        """The new primary stops taking the old primary's envelopes: the last change.

        After it nobody but the new primary commands the members, so their copies go first; were
        the seal to fail, a member is set back by pinning the old primary again.
        """
        for node in move["members"]:
            move["forgotten"].append(node)  # a lost answer may still have deleted them
            cls.ask(move, node, FORGET, {"move": move["id"]})
        try:
            cls.ask(move, move["target"], SEAL, {"move": move["id"]})
        except MovePrimary.StepError:
            # A lost answer may hide a seal that took: then the old primary must not roll back
            # (it would become a second primary beside the sealed one).
            sealed = cls.sealed(move)
            if sealed is None:
                move["unknown"] = True
            if not sealed:
                raise
        move["sealed"] = True

    @classmethod
    def sealed(cls, move: dict[str, Any]) -> bool | None:
        """Whether the new primary refuses the old primary now; None when it does not answer."""
        transport: FleetTransport = move["transport"]
        try:
            answer = dict(transport.run(move["target"], CHECK, {}))
        except Exception:  # noqa: BLE001 - an unreachable node is the third answer
            return None
        return not answer.get("ok")

    # ----- each node's side [key]

    @classmethod
    def node_step(cls, action: str, inputs: Mapping[str, Any]) -> Answer:
        """Runs one `move-primary.*` step the hop carried to this node.

        Args:
            action: One of NODE_STEPS.
            inputs: The step's inputs.

        Returns:
            Answer: `{"ok": True, ...}` with the step's fields, or `{"ok": False, "summary"}`.
        """
        handlers: dict[str, Callable[[Mapping[str, Any]], Answer]] = {
            SNAPSHOT: cls.node_snapshot,
            RESTORE: cls.node_restore,
            FORGET: cls.node_forget,
            ACCOUNTS_EXPORT: cls.node_accounts_export,
            ACCOUNTS_TAKE: cls.node_accounts_take,
            TAKE: cls.node_take,
            FOLLOW: cls.node_follow,
            CHECK: cls.node_check,
            SEAL: cls.node_seal,
            TICKET: cls.node_ticket,
            TICKET_KEY: cls.node_ticket_key,
        }
        if action in NOT_HERE:
            return {"ok": False, "summary": TEXT["not_wired"].format(step=action)}
        handler = handlers.get(action)
        if handler is None:
            return {"ok": False, "summary": TEXT["unknown"]}
        try:
            return handler(inputs)
        except (ValueError, KeyError, TypeError):
            return {"ok": False, "summary": TEXT["bad_input"]}

    @classmethod
    def paths(cls) -> dict[str, Path]:
        """The files the move touches on this node, by name."""
        from dreamference.accounts.accounts_jwt import KEY_FILE
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_settings import NodeSettings

        accounts = AccountsStore.default_path()
        return {
            "advertise": NodeSettings.path(),
            "primaryKey": NodeAdminHop.primary_key_path(),
            "accounts": accounts,
            "signingKey": accounts.parent / KEY_FILE,
            "ticketKey": accounts.parent / TICKET_KEY_FILE,
            "ticketPublic": accounts.parent / f"{TICKET_KEY_FILE}.pub",
        }

    @classmethod
    def copy_dir(cls, inputs: Mapping[str, Any]) -> Path:
        """This move's private folder of copies; a move id of another shape is refused."""
        move_id = str(inputs["move"])
        if not MOVE_ID.fullmatch(move_id):
            raise ValueError(move_id)
        return Path.home() / STATE_DIR / move_id

    @classmethod
    def node_snapshot(cls, inputs: Mapping[str, Any]) -> Answer:
        """Copies every file the move touches into a private folder; a missing one is noted."""
        folder = cls.copy_dir(inputs)
        folder.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        folder.chmod(PRIVATE_DIR_MODE)
        for name, path in cls.paths().items():
            copy = folder / name
            if path.exists():
                cls.write(copy, path.read_bytes(), PRIVATE_MODE)
                (folder / f"{name}.mode").write_text(f"{path.stat().st_mode & 0o777:o}")
            else:
                (folder / f"{name}.absent").write_text("")
        return {"ok": True}

    @classmethod
    def node_restore(cls, inputs: Mapping[str, Any]) -> Answer:
        """Puts every copied file back byte for byte and mode for mode; removes one that was absent."""
        folder = cls.copy_dir(inputs)
        if not folder.is_dir():
            return {"ok": False, "summary": TEXT["missing"]}
        for name, path in cls.paths().items():
            if (folder / f"{name}.absent").exists():
                path.unlink(missing_ok=True)
            elif (folder / name).exists():
                mode = int((folder / f"{name}.mode").read_text() or "600", 8)
                cls.write(path, (folder / name).read_bytes(), mode)
        return {"ok": True}

    @classmethod
    def node_forget(cls, inputs: Mapping[str, Any]) -> Answer:
        """Deletes this move's copies."""
        shutil.rmtree(cls.copy_dir(inputs), ignore_errors=True)
        return {"ok": True}

    @classmethod
    def node_accounts_export(cls, _inputs: Mapping[str, Any]) -> Answer:
        """A consistent copy of the accounts database (SQLite's backup), base64."""
        source = cls.paths()["accounts"]
        if not source.exists():
            return {"ok": True, "accounts": ""}
        with tempfile.TemporaryDirectory(prefix="ragon-move-") as work:
            target = Path(work) / "accounts.db"
            with (
                contextlib.closing(sqlite3.connect(source)) as src,
                contextlib.closing(sqlite3.connect(target)) as dst,
            ):
                src.backup(dst)
            data = target.read_bytes()
        return {"ok": True, "accounts": base64.b64encode(data).decode("ascii")}

    @classmethod
    def node_accounts_take(cls, inputs: Mapping[str, Any]) -> Answer:
        """Replaces this node's accounts database with the old primary's."""
        text = str(inputs["accounts"])
        if not text:
            cls.paths()["accounts"].unlink(missing_ok=True)
            return {"ok": True}
        data = base64.b64decode(text, validate=True)
        if len(data) > MAX_ACCOUNTS_BYTES or not data.startswith(b"SQLite format 3\x00"):
            raise ValueError("accounts")
        cls.write(cls.paths()["accounts"], data, PRIVATE_MODE)
        return {"ok": True}

    @classmethod
    def node_take(cls, _inputs: Mapping[str, Any]) -> Answer:
        """Makes this node the primary; returns its JWT public key and its ticket public key.

        Both keys are made here when missing (the JWT key as the accounts service makes it, the
        `admin-ticket` key beside it, mode 0600); neither private key leaves the node.
        """
        from cryptography.hazmat.primitives import serialization

        from dreamference.accounts.accounts_jwt import AccountsJwt
        from dreamference.node.node_settings import NodeSettings

        paths = cls.paths()
        signer = AccountsJwt(paths["signingKey"], issuer="")
        jwt_key = signer.public.public_bytes(
            serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
        ).decode("ascii")
        ticket_key = cls.ticket_public(paths["ticketKey"], paths["ticketPublic"])
        NodeSettings.set_self_primary()
        return {"ok": True, "jwtKey": jwt_key, "ticketKey": ticket_key}

    @classmethod
    def ticket_public(cls, private_path: Path, public_path: Path) -> str:
        """The `admin-ticket` public key in OpenSSH form, made (Ed25519) when there is none."""
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric import ed25519

        if private_path.exists() and public_path.exists():
            return public_path.read_text(encoding="ascii").strip()
        key = ed25519.Ed25519PrivateKey.generate()
        private = key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.OpenSSH,
            serialization.NoEncryption(),
        )
        public = key.public_key().public_bytes(
            serialization.Encoding.OpenSSH, serialization.PublicFormat.OpenSSH
        )
        cls.write(private_path, private, PRIVATE_MODE)
        cls.write(public_path, public + b"\n", PUBLIC_MODE)
        return public.decode("ascii")

    @classmethod
    def node_follow(cls, inputs: Mapping[str, Any]) -> Answer:
        """Pins the new primary and the key its envelopes are checked with (`primary-jwt.pub.pem`)."""
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric import rsa

        from dreamference.node.node_settings import NodeSettings

        primary = str(inputs["primaryId"])
        if not NODE_ID.fullmatch(primary):
            raise ValueError(primary)
        pem = str(inputs["jwtKey"]).encode("ascii")
        if not isinstance(serialization.load_pem_public_key(pem), rsa.RSAPublicKey):
            raise ValueError("jwtKey")
        cls.write(cls.paths()["primaryKey"], pem, PUBLIC_MODE)
        NodeSettings.set_pinned_primary(primary)
        return {"ok": True}

    @classmethod
    def node_check(cls, inputs: Mapping[str, Any]) -> Answer:
        """What this node follows, whether it pins the given key, whether it has a root helper."""
        from dreamference.node.node_settings import NodeSettings

        paths = cls.paths()
        pinned = paths["primaryKey"]
        expected = str(inputs.get("jwtKey") or "").encode("ascii")
        primary = NodeSettings.auth_primary()
        public = paths["ticketPublic"]
        return {
            "ok": True,
            "primary": primary,
            "follows": None if primary else NodeSettings.pinned_primary(),
            "keyMatches": bool(expected) and pinned.exists() and pinned.read_bytes() == expected,
            "helper": cls.helper_installed(),
            "ticketKey": public.read_text(encoding="ascii").strip()
            if primary and public.exists()
            else "",
            "jwtKey": cls.jwt_public(paths["signingKey"]) if primary else "",
        }

    @staticmethod
    def jwt_public(path: Path) -> str:
        """The public half of the JWT signing key at `path`, PEM; empty when there is none."""
        from cryptography.hazmat.primitives import serialization

        if not path.exists():
            return ""
        key = serialization.load_pem_private_key(path.read_bytes(), password=None)
        return (
            key.public_key()
            .public_bytes(
                serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
            )
            .decode("ascii")
        )

    @staticmethod
    def helper_installed() -> bool:
        """Whether this node has the root helper (its `primary-key set` moves with the primary)."""
        from dreamference.vllm_server.host_root_helper import HELPER_PATH

        return Path(HELPER_PATH).exists()

    @classmethod
    def node_seal(cls, inputs: Mapping[str, Any]) -> Answer:
        """The new primary drops the old primary's key and its copies: no other node commands it now."""
        folder = cls.copy_dir(inputs)
        cls.paths()["primaryKey"].unlink(missing_ok=True)
        shutil.rmtree(folder, ignore_errors=True)
        return {"ok": True}

    @classmethod
    def node_ticket(cls, inputs: Mapping[str, Any]) -> Answer:
        """Signs a `primary-key set <key>` ticket for one node's helper with this node's key."""
        from dreamference.admin.root_ticket import RootTicket

        node, key = str(inputs["node"]), str(inputs["key"])
        if not NODE_ID.fullmatch(node):
            raise ValueError(node)
        ticket = RootTicket.issue(
            str(cls.paths()["ticketKey"]),
            f"move-{secrets.token_hex(12)}",
            node,
            "primary-key",
            ["set", key],
        )
        return {"ok": True, "ticket": ticket}

    @classmethod
    def node_ticket_key(cls, inputs: Mapping[str, Any]) -> Answer:
        """Runs `primary-key set <key>` through this node's root helper with the ticket."""
        from dreamference.admin.root_ticket import RootTicket

        result = RootTicket.call("primary-key", ["set", str(inputs["key"])], str(inputs["ticket"]))
        if result.returncode != 0:
            return {"ok": False, "summary": (result.stderr or "").strip()[:200] or "refused"}
        return {"ok": True}

    @staticmethod
    def write(path: Path, data: bytes, mode: int) -> None:
        """Writes `data` to `path` atomically, with `mode` from the first byte."""
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, staging = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
        try:
            os.fchmod(fd, mode)
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            Path(staging).replace(path)
        except BaseException:
            Path(staging).unlink(missing_ok=True)
            raise
