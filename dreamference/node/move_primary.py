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
each file the move changes there (`snapshot`: the advertisement and the pinned key on a node that
follows, every file on the new primary), `restore` puts only those back (a file that did not
exist is removed; the accounts database through SQLite's backup, never by a rename), and
`forget` deletes the copies once the move ended either way, except on a node the roll back could
not restore. The old primary's accounts database, which its accounts service holds open, is
only read. No key leaves the node it was made on; only the accounts cross, once, from the old
primary to the new.
"""

from __future__ import annotations

import base64
import contextlib
import json
import os
import re
import secrets
import shutil
import sqlite3
import subprocess
import tempfile
import threading
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import IO, Any, ClassVar, Final

from dreamference.accounts.accounts_cutover import AccountsCutover
from dreamference.accounts.accounts_enterprise_secret_box import SECRET_KEY_BYTES, SECRET_KEY_FILE
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.admin.fleet_transport import FleetTransport
from dreamference.node.service_key import WINDOWS_OS_NAME, is_private_path, set_windows_acl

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
# Steps a node runs only once the process answering the hop registered them (`wire_here`, called
# by the runner's `admin-exec` child and by the move's own node): stopping and starting the
# messenger bridges, and the new primary signing an envelope for a member (the relay).
NOT_HERE: Final[tuple[str, ...]] = (BRIDGES_STOP, BRIDGES_START, RELAY)
# What the relay signs: any node step but the relay itself, and only while its move is open.
RELAYED: Final[tuple[str, ...]] = tuple(step for step in NODE_STEPS if step != RELAY)
RELAY_KEYS: Final[frozenset[str]] = frozenset({"move", "node", "action", "inputs"})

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
MOVE_FIELD: Final[str] = "move"
MOVE_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{16,64}")
NODE_ID: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")
PRIVATE_DIR_MODE: Final[int] = 0o700
PRIVATE_MODE: Final[int] = 0o600
PUBLIC_MODE: Final[int] = 0o644
MAX_ACCOUNTS_BYTES: Final[int] = 64 * 1024 * 1024
# The largest request or envelope a node step may come in: the accounts database in base64 plus
# one MiB for the rest. Every other admin request keeps the hop's and the runner's 1 MiB cap.
MAX_STEP_BYTES: Final[int] = MAX_ACCOUNTS_BYTES * 4 // 3 + 1024 * 1024
# The usual cap of an admin request or envelope; only a node step's may pass it.
SMALL_REQUEST_BYTES: Final[int] = 1024 * 1024
# The JSON objects, arrays and members (counted as `{`, `[`, `,`, `:`) a request past 1 MiB may
# hold: a node step has a few dozen; base64 and a token contain none of these characters.
STEP_STRUCTURE_MAX: Final[int] = 512
FILES: Final[tuple[str, ...]] = (
    "advertise",
    "primaryKey",
    "accounts",
    "enterpriseKey",
    "signingKey",
    "jwtNext",
    "jwtRetiring",
    "jwtState",
    "envelopeKey",
    "ticketKey",
    "ticketPublic",
)
# What the move changes on a node that only follows (a member, the old primary): its advertisement
# and the pinned key. The old primary's accounts database, held open by its accounts service, is
# never copied, written or put back.
FOLLOWER_FILES: Final[tuple[str, ...]] = ("advertise", "primaryKey")
# The files that hold a secret: on Windows, whatever mode the snapshot recorded (NTFS reports a
# synthesized 0666/0444), a restore leaves each with a private ACL.
SECRET_FILES: Final[frozenset[str]] = frozenset(
    {"accounts", "enterpriseKey", "signingKey", "jwtNext", "jwtRetiring", "jwtState"}
    | {"envelopeKey", "ticketKey"}
)
SQLITE_SIDECARS: Final[tuple[str, ...]] = ("-journal", "-wal", "-shm")
ACCOUNTS: Final[str] = "accounts"
ENTERPRISE_KEY: Final[str] = "enterpriseKey"
# The node steps each part of the move needs; a node with a root helper also needs TICKET_KEY.
NEEDS: Final[dict[str, tuple[str, ...]]] = {
    "own": (
        CHECK,
        SNAPSHOT,
        RESTORE,
        FORGET,
        ACCOUNTS_EXPORT,
        BRIDGES_STOP,
        BRIDGES_START,
        FOLLOW,
        TICKET,
    ),
    "target": (
        CHECK,
        SNAPSHOT,
        RESTORE,
        FORGET,
        ACCOUNTS_TAKE,
        BRIDGES_STOP,
        BRIDGES_START,
        TAKE,
        SEAL,
        RELAY,
        TICKET,
    ),
    "member": (CHECK, SNAPSHOT, RESTORE, FORGET, FOLLOW),
}
# The hop's refusal that proves a seal took: the node holds no primary key any more.
SEALED_REFUSAL: Final[str] = "no_primary_key"
# The messenger bridges a move carries, each a user unit the old primary turns off and the new one
# turns on where it is set up, with the verbs of the bridge's own `stop` and `start` (`ragon chat
# stop` is `disable --now`), so the old node's unit does not come back at its next boot. Signal is
# a system unit whose linked device stays on the node it was linked on, and the Matrix homeserver
# is a container holding its own database on its node; a move leaves both where they are.
BRIDGE_UNITS: Final[dict[str, str]] = {
    "chat": "ragon-chat.service",
}
BRIDGE_VERBS: Final[dict[str, tuple[str, ...]]] = {
    "stop": ("disable", "--now"),
    "start": ("enable", "--now"),
}
BRIDGES_FILE: Final[str] = "bridges.json"
SYSTEMCTL_TIMEOUT_S: Final[int] = 60
# One call over the pairing: long enough for the accounts database at a slow link.
HOP_TIMEOUT_S: Final[int] = 600

TEXT: Final[dict[str, str]] = {
    "no_target": "Choose the node that becomes the primary.",
    "own": "{node} is already the primary.",
    "not_listed": "{node} is not a node of this group.",
    "not_primary": "Only the primary can move the primary.",
    "unreachable": "{node} does not answer; every node must answer before the move.",
    "not_secondary": "{node} is not a secondary of this primary.",
    "update": "{node} runs an older version; update it before the move.",
    "cannot": "{node} cannot run {steps} yet; nothing was changed.",
    "busy": "{node} is busy: {holder} runs {running} since {since}.",
    "step_failed": "The move stopped at {step} on {node}: {reason}",
    "rolled_back": "Every change was rolled back; {old} is still the primary.",
    "not_rolled_back": "Not rolled back on {nodes}. Run the steps below at each of them.",
    "manual_restore": "On {node}: ragon-admin node primary {old}",
    "manual_follow": "On {node}: ragon-admin node primary {primary} ({fault})",
    "no_ca": "the CA of {primary} is not known yet",
    "other_ca": "another CA is pinned for {primary} in {path}",
    "manual_self": "On {node}: ragon-admin node primary --self ({fault})",
    "manual_seal": "On {node}: rm ~/.config/dreamference/primary-jwt.pub.pem",
    "unknown_seal": (
        "{new} is the primary and every node follows it, but {new} did not confirm its last step:"
        " it may still take orders from {old}. Nothing was rolled back."
    ),
    "manual_helper": "On {node}: sudo ragon-admin host root-helper install",
    "moved": "{new} is the primary now; every node follows it and {old} is a secondary.",
    "company_carried": "Company sign-in setup was carried over.",
    "company_key_missing": "Set up company sign-in again before moving the primary.",
    "reconnect": "Open Admin mode on {new} to continue.",
    "no_ticket_key": "{node} has a root helper but this primary has no ticket key to move.",
    "not_wired": "This node cannot run {step} yet.",
    "not_paired": "{node} is not paired with this primary; run ragon-admin node add {node} here.",
    "relay_closed": "This node relays a step only while it takes the primary role in a move.",
    "bridges_not_set_up": (
        "{bridges} runs on {old} but is not set up on {node}; set it up there first, or stop it."
    ),
    "bridge_failed": "The {bridge} bridge did not {verb}.",
    "bridge_absent": "{bridges} is not set up on this node.",
    "unknown": "Unknown move step.",
    "bad_input": "A move step got an input it does not take.",
    "missing": "This node holds no copy for this move.",
    "follow_mismatch": "{node} does not follow {new}.",
    "accounts_large": "The accounts database is larger than a move can carry (64 MiB).",
    "done": "Done.",
}

JobFunction = Callable[..., Mapping[str, Any]]
Answer = dict[str, Any]


class MovePrimary:
    """The move-primary wizard: the primary's side (`run`) and each node's side (`node_step`)."""

    class StepError(Exception):
        """A step of the move that a node refused or did not answer."""

        def __init__(self, node: str, reason: str, answered: bool = False) -> None:
            """Keeps the node, the reason and whether the node answered (a refusal) or not."""
            super().__init__(f"{node}: {reason}")
            self.node = node
            self.reason = reason
            self.answered = answered

    class Wire:
        """The primary's `FleetTransport` for a move: its own node runs here, the others over SSH.

        A member is reached through the pairing the primary holds (`NodePairing`), with one
        envelope signed by this node's JWT key on standard input (`serve-job admin-action`), up to
        MAX_STEP_BYTES each way. The member's answer comes back unchanged, a refusal with its
        `refused` key included; a call with no answer raises, so the move tells a refusal (nothing
        changed) from a lost answer (something may have). A relay is two calls: the new primary
        signs the step, and this node carries the signed envelope over its own pairing.

        The change lock of every node of the group is taken by `ragon web` when it starts the
        `node.primary` job and bound to the job until it ends (the lock bridge), so `lock` has
        nothing more to take.
        """

        def __init__(
            self,
            own: str,
            admin: Mapping[str, Any] | None = None,
            timeout: float = HOP_TIMEOUT_S,
        ) -> None:
            """Keeps this node's id, the admin the envelopes name and the time one call may take."""
            self.own = own
            self.admin = {
                "id": str((admin or {}).get("id", "")),
                "username": str((admin or {}).get("username", "")),
            }
            self.timeout = timeout

        def lock(self, node: str, action: str) -> contextlib.AbstractContextManager[None]:
            """Nothing to take: `ragon web` holds the node's change lock for the job."""
            del node, action
            return contextlib.nullcontext()

        def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
            """Runs one node step on `node` and answers what the node answered.

            Raises:
                ValueError: The action is no node step (the wire signs nothing else).
                LookupError: The node is not paired or not on the network.
                ConnectionError: The call ended with no answer.
            """
            if action not in NODE_STEPS:
                raise ValueError(action)
            if node == self.own:
                MovePrimary.wire_here()
                return MovePrimary.node_step(action, dict(inputs))
            answer = self.carry(node, MovePrimary.envelope(node, action, inputs, self.admin))
            if action != RELAY or not answer.get("ok"):
                return answer
            signed = answer.get("envelope")
            if not isinstance(signed, dict):
                raise ConnectionError(node)
            return self.carry(str(inputs["node"]), signed)

        def carry(self, node: str, envelope: Mapping[str, Any]) -> dict[str, Any]:
            """Sends one signed envelope to `node` over the pairing; the node's answer."""
            from dreamference.node.node_admin_hop import ADMIN_ACTION
            from dreamference.node.node_pairing import NodePairing

            record = next((one for one in NodePairing.paired() if one["node"] == node), None)
            if record is None:
                raise LookupError(TEXT["not_paired"].format(node=node))
            command = NodePairing.ssh_command(record, ADMIN_ACTION)
            # ASCII only: the member refuses an envelope past 1 MiB with any other character.
            data = json.dumps(envelope).encode("ascii")
            out = MovePrimary.call(command, data, self.timeout)
            try:
                answer = json.loads(out.decode("utf-8").strip().splitlines()[-1])
            except (ValueError, IndexError) as error:
                raise ConnectionError(node) from error
            if not isinstance(answer, dict) or not isinstance(answer.get("ok"), bool):
                raise ConnectionError(node)
            return answer

    # Node steps of NOT_HERE that another module runs, registered there with `wire`; `check`
    # reports them, so the move refuses before its first change on a node that lacks one.
    WIRED: ClassVar[dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]] = {}

    @classmethod
    def wire(cls, step: str, handler: Callable[[Mapping[str, Any]], dict[str, Any]]) -> None:
        """Registers the module that runs a NOT_HERE step (the bridges, the relay) on this node."""
        if step not in NOT_HERE:
            raise ValueError(step)
        cls.WIRED[step] = handler

    @classmethod
    def wire_here(cls) -> None:
        """Registers this node's runners of the bridges and the relay; one already wired stays.

        Called by the process that answers a node step (the runner's `admin-exec` child, the
        move's own node), so `check` lists them on every node that can run them.
        """
        cls.WIRED.setdefault(BRIDGES_STOP, cls.node_bridges_stop)
        cls.WIRED.setdefault(BRIDGES_START, cls.node_bridges_start)
        cls.WIRED.setdefault(RELAY, cls.node_relay)

    @classmethod
    def envelope(
        cls, node: str, action: str, inputs: Mapping[str, Any], admin: Mapping[str, str]
    ) -> dict[str, Any]:
        """One admin envelope for `node`, signed with this node's JWT key (ADMIN_UI §4.5).

        Raises:
            FileNotFoundError: This node has no JWT key (it is no primary).
        """
        from dreamference.accounts.accounts_envelope_jwt import AccountsEnvelopeJwt
        from dreamference.node.node_admin_hop import (
            ENVELOPE_ISSUER,
            ENVELOPE_LIFETIME_S,
            NodeAdminHop,
        )

        key = cls.paths()["signingKey"]
        if not key.is_file():  # the envelope signer would make one from it
            raise FileNotFoundError(key.name)
        now = int(time.time())
        claims = {
            "iss": ENVELOPE_ISSUER,
            "sub": str(admin.get("id", "")),
            "name": str(admin.get("username", "")),
            "op": "admin-action",
            "node": node,
            "act": action,
            "ih": NodeAdminHop.hop_hash(action, dict(inputs)),
            "th": "",
            "nonce": secrets.token_hex(16),
            "iat": now,
            "exp": now + ENVELOPE_LIFETIME_S,
        }
        return {
            "token": AccountsEnvelopeJwt.open(key.parent, "", create=False).sign(claims),
            "action": action,
            "inputs": dict(inputs),
            "admin": dict(admin),
            "ticket": "",
        }

    @staticmethod
    def call(command: list[str], data: bytes, timeout: float) -> bytes:
        """Runs one call over the pairing: `data` in, the answer out, at most MAX_STEP_BYTES.

        Raises:
            ConnectionError: The call failed, ran past `timeout` or answered too much.
        """
        process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
        )
        stdin, stdout = process.stdin, process.stdout
        if stdin is None or stdout is None:
            process.kill()
            raise ConnectionError(command[-1])

        def feed() -> None:
            with contextlib.suppress(OSError):
                stdin.write(data)
            with contextlib.suppress(OSError):
                stdin.close()

        timer = threading.Timer(timeout, process.kill)
        writer = threading.Thread(target=feed, daemon=True)
        timer.start()
        writer.start()
        out = b""
        try:
            out = stdout.read(MAX_STEP_BYTES + 2)
        finally:
            if len(out) > MAX_STEP_BYTES + 1:  # an answer too long is not read to its end
                process.kill()
            stdout.close()
            process.wait()  # the timer still kills a child that closed its output and lingers
            timer.cancel()
            writer.join(timeout=5)
        if process.returncode != 0 or len(out) > MAX_STEP_BYTES + 1:
            raise ConnectionError(command[-1])
        return out

    @staticmethod
    def read_request(source: IO[str], limit: int) -> tuple[str | None, int]:
        """Reads at most `limit` + 1 bytes of one request: its text (None when not UTF-8), its size.

        A text stream is read through its byte buffer when it has one, so the cap counts bytes,
        never characters (one character can take four).
        """
        buffer = getattr(source, "buffer", None)
        data = (buffer if buffer is not None else source).read(limit + 1)
        if isinstance(data, str):
            return data, len(data.encode("utf-8", "surrogatepass"))
        try:
            return data.decode("utf-8"), len(data)
        except UnicodeDecodeError:
            return None, len(data)

    @staticmethod
    def large_request_ok(text: str, size: int) -> bool:
        """Whether a request past 1 MiB may be parsed: it shows a node step's shape unparsed.

        Both the member's hop and its runner (`admin-exec`) ask this before `json.loads`: the
        request fits MAX_STEP_BYTES, is ASCII (base64 and a token are) and holds at most
        STEP_STRUCTURE_MAX objects, arrays and members (many small containers cost a parser about
        25 times their text; a node step is a handful of fields and one long base64 string).
        """
        return (
            size <= MAX_STEP_BYTES
            and text.isascii()
            and sum(text.count(mark) for mark in "{[,:") <= STEP_STRUCTURE_MAX
        )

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
            "no_ca": [],  # the nodes that pinned no CA for the new primary before the move
            "pending": {},  # what a follower's services still need, by node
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
                cls.forget(move, keep=left)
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
        answer = cls.answer(
            ok=True,
            summary=f"{summary} {TEXT['reconnect'].format(new=move['target'])}",
            primary=move["target"],
            steps=move["lines"],
            manual=move["manual"],
        )
        if move.get("companySignInCarried"):
            answer["summary"] += f" {TEXT['company_carried']}"
            answer["companySignInCarried"] = True
        return answer

    @classmethod
    def unknown(cls, move: dict[str, Any], summary: str) -> Answer:
        """The seal's answer was lost and the new primary does not answer: no roll back.

        Every other change is done (the new primary is the only primary, every node follows it),
        so rolling back could leave two primaries; the admin finishes the last step by hand.
        """
        new, old = move["target"], move["own"]
        cls.switch_followers(move)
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
                relay = {"move": move["id"], "node": node, "action": step, "inputs": body}
                answer = dict(transport.run(move["via"][node], RELAY, relay))
        except Exception as error:
            raise cls.StepError(node, type(error).__name__) from error
        if not answer.get("ok"):
            reason = str(answer.get("summary") or TEXT["unknown"])
            raise cls.StepError(node, reason, answered=True)
        return answer

    @classmethod
    def changing(
        cls,
        move: dict[str, Any],
        node: str,
        step: str,
        inputs: Mapping[str, Any],
        back: Callable[[], object],
    ) -> Answer:
        """Runs a step whose undo is `back`, recorded once the step may have changed the node.

        A step the node refused (it answered) changed nothing, so nothing is recorded and the roll
        back asks nothing of it; a done step, or one whose answer was lost, records `back`.
        """
        try:
            answer = cls.ask(move, node, step, inputs)
        except MovePrimary.StepError as failure:
            if not failure.answered:
                cls.undo(move, step, node, back)
            raise
        cls.undo(move, step, node, back)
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
            if node in move["no_ca"]:
                inputs["dropCa"] = target
            inputs["switch"] = node in move["members"]  # no other node's services changed yet
            routes = [move["via"][node]]
            if node not in (own, target):
                routes.append(target if routes[0] == own else own)
            for attempt, route in enumerate(routes, start=1):
                move["via"][node] = route
                try:
                    pending = cls.ask(move, node, step, inputs).get("pending")
                except MovePrimary.StepError:
                    if attempt == len(routes):
                        raise
                else:
                    if pending:
                        cls.follow_by_hand(move, node, own, pending)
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
    def forget(cls, move: dict[str, Any], keep: Sequence[str] = ()) -> None:
        """Deletes every node's copies once the move ended; best effort, a copy left is private.

        A node in `keep` was not rolled back: its copies are what the manual repair works from.
        """
        for node in move.get("snapped", []):
            if node in keep:
                continue
            if move.get("sealed") and (node == move["target"] or node in move["forgotten"]):
                continue  # deleted before the seal, or by the new primary as it sealed
            with contextlib.suppress(MovePrimary.StepError):
                cls.ask(move, node, FORGET, {"move": move["id"]})

    # ----- the steps, in order

    @classmethod
    def step_check(cls, move: dict[str, Any]) -> None:
        """Finishes pending retirements and checks each node before the first move step.

        The old primary needs its `admin-ticket` key when any node has a root helper: without it
        no helper can be moved, so the move is refused here rather than after every change.
        """
        checked: dict[str, Answer] = {}
        for node in [move["own"], move["target"], *move["members"]]:
            answer = cls.ask(move, node, CHECK, {"primaryId": move["own"], "caOf": move["target"]})
            checked[node] = answer
            if answer.get("caPinned") is False:
                move["no_ca"].append(node)
            if node == move["own"] and not answer.get("primary"):
                raise cls.StepError(node, TEXT["not_primary"])
            if node != move["own"] and answer.get("follows") != move["own"]:
                raise cls.StepError(node, TEXT["not_secondary"].format(node=node))
            cls.check_steps(move, node, answer)
            if node == move["own"]:
                move["helper_key"] = answer.get("ticketKey") or ""
                move["own_key"] = answer.get("jwtKey") or ""
            if answer.get("helper"):
                move.setdefault("helpers", []).append(node)
        helpers = move.get("helpers", [])
        if helpers and not move.get("helper_key"):
            raise cls.StepError(move["own"], TEXT["no_ticket_key"].format(node=helpers[0]))
        cls.check_bridges(move, checked)

    @classmethod
    def check_bridges(cls, move: dict[str, Any], checked: Mapping[str, Mapping[str, Any]]) -> None:
        """Refuses a move whose new primary has a running bridge of the old one not set up."""
        own, target = move["own"], move["target"]
        running = checked[own].get("bridgesRunning") or []
        set_up = checked[target].get("bridgesSetUp") or []
        absent = [name for name in running if name not in set_up]
        if absent:
            reason = TEXT["bridges_not_set_up"].format(
                bridges=", ".join(absent), old=own, node=target
            )
            raise cls.StepError(target, reason)

    @classmethod
    def check_steps(cls, move: dict[str, Any], node: str, answer: Mapping[str, Any]) -> None:
        """Refuses a node that cannot run a step the move will send it."""
        can = answer.get("steps")
        if not isinstance(can, list):
            raise cls.StepError(node, TEXT["update"].format(node=node))
        part = "own" if node == move["own"] else "target" if node == move["target"] else "member"
        needed = [*NEEDS[part], *([TICKET_KEY] if answer.get("helper") else [])]
        missing = [step for step in needed if step not in can]
        if missing:
            raise cls.StepError(node, TEXT["cannot"].format(node=node, steps=", ".join(missing)))

    @classmethod
    def snapshot_files(cls, move: dict[str, Any], node: str) -> tuple[str, ...]:
        """The files the move may change on `node`: all of them on the target, else two."""
        return FILES if node == move["target"] else FOLLOWER_FILES

    @classmethod
    def step_snapshot(cls, move: dict[str, Any]) -> None:
        """Each node keeps a private copy of every file the move touches."""
        move["snapped"] = []
        for node in [move["own"], move["target"], *move["members"]]:
            move["snapped"].append(node)  # a lost answer may still have left copies
            files = list(cls.snapshot_files(move, node))
            cls.ask(move, node, SNAPSHOT, {"move": move["id"], "files": files})

    @classmethod
    def step_accounts(cls, move: dict[str, Any]) -> None:
        """The accounts go from the old primary to the new one."""
        exported = cls.ask(move, move["own"], ACCOUNTS_EXPORT)
        transfer = {
            "accounts": exported.get("accounts", ""),
            "enterpriseKey": exported.get("enterpriseKey", ""),
        }
        cls.restore_later(move, move["target"])
        taken = cls.ask(move, move["target"], ACCOUNTS_TAKE, transfer)
        move["companySignInCarried"] = taken.get("companySignInCarried") is True

    @classmethod
    def step_bridges(cls, move: dict[str, Any]) -> None:
        """The old primary stops its bridges; the new one starts the same ones.

        Each undo is recorded once its step may have run: a refused stop leaves nothing to start.
        """
        own, target = move["own"], move["target"]
        stopped = cls.changing(
            move,
            own,
            BRIDGES_STOP,
            {"move": move["id"]},
            lambda: cls.ask(move, own, BRIDGES_START, {"move": move["id"]}),
        )
        running = stopped.get("bridges", [])
        if not running:
            return
        cls.changing(
            move,
            target,
            BRIDGES_START,
            {"bridges": running},
            lambda: cls.ask(move, target, BRIDGES_STOP, {"bridges": running}),
        )

    @classmethod
    def step_role(cls, move: dict[str, Any]) -> None:
        """The new node takes the role; its JWT key and ticket key are what the others pin."""
        cls.restore_later(move, move["target"])
        answer = cls.ask(move, move["target"], TAKE)
        move["jwt_key"] = str(answer.get("jwtKey") or "")
        move["ticket_key"] = str(answer.get("ticketKey") or "")
        move["ca"] = str(answer.get("caPem") or "")

    @classmethod
    def follow(cls, move: dict[str, Any], node: str) -> None:
        """One node pins the new primary, its key and its CA, then shows that it follows it.

        A member's services follow at once. The old primary's wait for the seal
        (`switch_followers`): until then its accounts service answers for the whole group.
        """
        inputs = {"primaryId": move["target"], "jwtKey": move["jwt_key"]}
        cls.restore_later(move, node)
        switch = node != move["own"]
        followed = cls.ask(move, node, FOLLOW, {**inputs, "caPem": move["ca"], "switch": switch})
        move["pending"][node] = followed.get("pending")
        if node != move["own"]:
            move["via"][node] = move["target"]
        answer = cls.ask(move, node, CHECK, inputs)
        if answer.get("follows") != move["target"] or not answer.get("keyMatches"):
            raise cls.StepError(node, TEXT["follow_mismatch"].format(node=node, new=move["target"]))

    @classmethod
    def switch_followers(cls, move: dict[str, Any]) -> None:
        """The old primary's services follow, now that the move stands; names what is left by hand."""
        own, new = move["own"], move["target"]
        inputs = {"primaryId": new, "jwtKey": move["jwt_key"], "caPem": move["ca"], "switch": True}
        try:
            move["pending"][own] = cls.ask(move, own, FOLLOW, inputs).get("pending")
        except MovePrimary.StepError as failure:
            move["pending"][own] = failure.reason
        for node, pending in move["pending"].items():
            if pending:
                cls.follow_by_hand(move, node, new, pending)

    @staticmethod
    def follow_by_hand(move: dict[str, Any], node: str, primary: str, fault: str) -> None:
        """Adds the manual step for a node that follows `primary` while its services do not."""
        line = TEXT["manual_follow"].format(node=node, primary=primary, fault=fault)
        if line not in move["manual"]:
            move["manual"].append(line)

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

            try:
                cls.ask(move, node, TICKET_KEY, {"key": key, "ticket": ticket})
            except MovePrimary.StepError as failure:
                # As `changing`: a refusal changed nothing, a lost answer may have.
                if not failure.answered:
                    cls.undo(move, TICKET_LABEL, node, back)
                raise
            cls.undo(move, TICKET_LABEL, node, back)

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
            left = cls.ask(move, move["target"], SEAL, {"move": move["id"]}).get("pending")
            if left:
                line = TEXT["manual_self"].format(node=move["target"], fault=left)
                move["manual"].append(line)
        except MovePrimary.StepError:
            # A lost answer may hide a seal that took: then the old primary must not roll back
            # (it would become a second primary beside the sealed one).
            sealed = cls.sealed(move)
            if sealed is None:
                move["unknown"] = True
            if not sealed:
                raise
        move["sealed"] = True
        cls.switch_followers(move)

    @classmethod
    def sealed(cls, move: dict[str, Any]) -> bool | None:
        """Whether the new primary refuses the old primary now; None when that is not known.

        Only the hop's own refusal for a node with no primary key proves the seal took; any
        other refusal (a clock skew, a step not wired yet) or no answer leaves it unknown.
        """
        transport: FleetTransport = move["transport"]
        try:
            answer = dict(transport.run(move["target"], CHECK, {}))
        except Exception:  # noqa: BLE001 - an unreachable node is the third answer
            return None
        if answer.get("ok"):
            return False
        return True if answer.get("refused") == SEALED_REFUSAL else None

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
        handler = handlers.get(action)
        if action in NOT_HERE:
            handler = cls.WIRED.get(action)
            if handler is None:
                return {"ok": False, "summary": TEXT["not_wired"].format(step=action)}
        if handler is None:
            return {"ok": False, "summary": TEXT["unknown"]}
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        try:
            if action in (SNAPSHOT, RESTORE, TAKE, FOLLOW, FORGET, SEAL):
                with NodeAdminRuntime.pin_lock():
                    return dict(handler(inputs))
            return dict(handler(inputs))
        except (ValueError, KeyError, TypeError, sqlite3.DatabaseError):
            return {"ok": False, "summary": TEXT["bad_input"]}

    @classmethod
    def paths(cls) -> dict[str, Path]:
        """The files the move touches on this node, by name."""
        from dreamference.accounts.accounts_jwt import KEY_FILE
        from dreamference.accounts.accounts_key_set import (
            ENVELOPE_FILE,
            NEXT_FILE,
            RETIRING_FILE,
            STATE_FILE,
        )
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_settings import NodeSettings

        accounts = AccountsStore.default_path()
        return {
            "advertise": NodeSettings.path(),
            "primaryKey": NodeAdminHop.primary_key_path(),
            "accounts": accounts,
            "enterpriseKey": accounts.with_name(SECRET_KEY_FILE),
            "signingKey": accounts.parent / KEY_FILE,
            "jwtNext": accounts.parent / NEXT_FILE,
            "jwtRetiring": accounts.parent / RETIRING_FILE,
            "jwtState": accounts.parent / STATE_FILE,
            "envelopeKey": accounts.parent / ENVELOPE_FILE,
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
    def has_move_pin(cls, primary: str, pem: bytes, inputs: object) -> bool:
        """Matches the former primary's key to the target's private snapshot while a move is open."""
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        if not primary or not isinstance(inputs, dict):
            return False
        try:
            # Relay, restore and seal name the move; CHECK and ticket steps do not.
            folders = (
                (cls.copy_dir(inputs),)
                if MOVE_FIELD in inputs
                else (Path.home() / STATE_DIR).glob("*")
            )
            for folder in folders:
                copy = folder / "primaryKey"
                # Only a target snapshot contains a signing key (or its absence marker).
                target = (folder / "signingKey").is_file() or (
                    folder / "signingKey.absent"
                ).is_file()
                if (
                    MOVE_ID.fullmatch(folder.name)
                    and target
                    and copy.is_file()
                    and NodeAdminRuntime.read_pin(copy) == (primary, pem)
                ):
                    return True
        except (OSError, ValueError):
            return False
        return False

    @classmethod
    def node_snapshot(cls, inputs: Mapping[str, Any]) -> Answer:
        """Copies the named files into a private folder; a missing one is noted.

        `inputs["files"]` names the files the move may change here (of FILES); no other file is
        copied, so none other is ever put back. The accounts database is copied with SQLite's
        backup, a consistent copy even while a connection writes it.
        """
        folder = cls.copy_dir(inputs)
        names = [str(name) for name in inputs["files"]]
        if not names or any(name not in FILES for name in names):
            raise ValueError("files")
        folder.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        folder.chmod(PRIVATE_DIR_MODE)
        paths = cls.paths()
        for name in names:
            path, copy = paths[name], folder / name
            if not path.exists():
                (folder / f"{name}.absent").write_text("")
                continue
            data = None
            if name == ACCOUNTS:  # SQLite's backup writes it back, never a rename
                cls.sqlite_copy(path, copy, PRIVATE_MODE)
                mode = path.stat().st_mode & 0o777
            else:
                # A settings writer can replace the live path independently of the move.
                with path.open("rb") as source:
                    data = source.read()
                    mode = os.fstat(source.fileno()).st_mode & 0o777
                cls.write(copy, data, PRIVATE_MODE)
            (folder / f"{name}.mode").write_text(f"{mode:o}")
            if data is not None:
                private = name in SECRET_FILES or mode & 0o077 == 0
                cls.write(cls.kept_beside(path, folder), data, mode, private=private)
        return {"ok": True}

    @classmethod
    def node_restore(cls, inputs: Mapping[str, Any]) -> Answer:
        """Puts back each file the snapshot copied, mode for mode; removes one that was absent.

        Only the snapshot's files are touched, and a file that still equals its copy is left as
        it is. The accounts database goes back through SQLite's backup into the live file, so a
        connection that holds it open keeps reading and writing the restored database.
        """
        folder = cls.copy_dir(inputs)
        if not folder.is_dir():
            return {"ok": False, "summary": TEXT["missing"]}
        for name, path in cls.paths().items():
            if (folder / f"{name}.absent").exists():
                sidecars = SQLITE_SIDECARS if name == ACCOUNTS else ()
                for suffix in ("", *sidecars):
                    path.with_name(path.name + suffix).unlink(missing_ok=True)
            elif (folder / name).exists():
                cls.restore_file(name, path, folder)
        cls.drop_ca(inputs)
        return {"ok": True, "pending": cls.switch_role() if inputs.get("switch") else ""}

    @classmethod
    def drop_ca(cls, inputs: Mapping[str, Any]) -> None:
        """A roll back removes the CA that the move pinned here for `inputs["dropCa"]`."""
        from dreamference.accounts.accounts_secondary import AccountsSecondary

        node = str(inputs.get("dropCa") or "")
        if not node:
            return
        if not NODE_ID.fullmatch(node):
            raise ValueError(node)
        AccountsSecondary.machine_ca_path(node).unlink(missing_ok=True)
        AccountsSecondary.name_path(node).unlink(missing_ok=True)
        AccountsSecondary.ca_path(node).unlink(missing_ok=True)

    @classmethod
    def pin_ca(cls, primary: str, pem: str) -> str:
        """Pins the CA of the new primary's gate; why it is not pinned, or empty.

        One that is pinned already stays, as in `ragon-admin node primary`: another one is named.
        """
        from cryptography import x509

        from dreamference.accounts.accounts_secondary import AccountsSecondary
        from dreamference.vllm_server.model_gate_tls import ModelGateTls

        path, ca = AccountsSecondary.ca_path(primary), pem.encode("ascii")
        if ca:
            x509.load_pem_x509_certificate(ca)
        if path.is_file():
            differs = ca and path.read_bytes().strip() != ca.strip()
            return TEXT["other_ca"].format(primary=primary, path=path) if differs else ""
        if not ca:
            return TEXT["no_ca"].format(primary=primary)
        path.parent.mkdir(parents=True, exist_ok=True)
        AccountsSecondary.machine_ca_path(primary).unlink(missing_ok=True)
        AccountsSecondary.name_path(primary).unlink(missing_ok=True)
        ModelGateTls.write_private(path, ca)
        return ""

    @staticmethod
    def kept_beside(path: Path, folder: Path) -> Path:
        """Where the move whose copies are in `folder` keeps `path`'s file beside its place."""
        return path.with_name(f".{path.name}.{folder.name}.kept")

    @classmethod
    def restore_file(cls, name: str, path: Path, folder: Path) -> None:
        """Puts one copied file back; a file that already equals its copy is not rewritten.

        The snapshot's second copy beside the file goes back by rename, which a full disk allows.
        """
        copy = folder / name
        mode = int((folder / f"{name}.mode").read_text() or "600", 8)
        private = name in SECRET_FILES or mode & 0o077 == 0
        if name == ACCOUNTS:
            cls.sqlite_copy(copy, path, mode, private=private)
        elif not (
            path.exists()
            and cls.mode_holds(path, mode, private=private)
            and path.read_bytes() == copy.read_bytes()
        ):
            data, kept = copy.read_bytes(), cls.kept_beside(path, folder)
            if (
                kept.is_file()
                and kept.read_bytes() == data
                and cls.mode_holds(kept, mode, private=private)
            ):
                kept.replace(path)
            else:
                cls.write(path, data, mode, private=private)

    @staticmethod
    def mode_holds(path: Path, mode: int, *, private: bool) -> bool:
        """Whether `path` already has `mode`; on Windows a private file means a private ACL."""
        if os.name != WINDOWS_OS_NAME:
            return path.stat().st_mode & 0o777 == mode
        return not private or is_private_path(path)  # NTFS has no POSIX mode bits

    @staticmethod
    def sqlite_copy(source: Path, target: Path, mode: int, *, private: bool | None = None) -> None:
        """Copies the database at `source` into `target` with SQLite's backup, never a rename.

        The target file keeps its inode, so a connection open on it sees the copied database.
        """
        target.parent.mkdir(parents=True, exist_ok=True)
        os.close(os.open(target, os.O_CREAT | os.O_RDWR, mode))
        target.chmod(mode)
        if mode & 0o077 == 0 if private is None else private:
            set_windows_acl(target, private=True)
        with (
            contextlib.closing(sqlite3.connect(source)) as src,
            contextlib.closing(sqlite3.connect(target)) as dst,
        ):
            src.backup(dst)

    @classmethod
    def node_forget(cls, inputs: Mapping[str, Any]) -> Answer:
        """Deletes this move's copies."""
        folder = cls.copy_dir(inputs)
        for path in cls.paths().values():
            with contextlib.suppress(OSError):
                cls.kept_beside(path, folder).unlink(missing_ok=True)
        shutil.rmtree(folder, ignore_errors=True)
        return {"ok": True}

    @classmethod
    def node_accounts_export(cls, _inputs: Mapping[str, Any]) -> Answer:
        """A consistent copy of the accounts database (SQLite's backup), base64."""
        paths = cls.paths()
        source = paths["accounts"]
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
        if len(data) > MAX_ACCOUNTS_BYTES:
            return {"ok": False, "summary": TEXT["accounts_large"]}
        key_path = paths["enterpriseKey"]
        key = key_path.read_bytes() if key_path.is_file() else b""
        if key and len(key) != SECRET_KEY_BYTES:
            raise ValueError("enterprise key")
        return {
            "ok": True,
            "accounts": base64.b64encode(data).decode("ascii"),
            "enterpriseKey": base64.b64encode(key).decode("ascii"),
        }

    @staticmethod
    def accounts_have_company_sign_in(path: Path) -> bool:
        """Check the staged accounts database for stored company credentials."""
        with contextlib.closing(sqlite3.connect(path)) as db:
            return AccountsEnterpriseStore.has_setup(db)

    @classmethod
    @contextlib.contextmanager
    def enterprise_key_installed(cls, key: bytes, path: Path | None = None) -> Iterator[None]:
        """The company sign-in key in place (removed when empty), put back if the block fails.

        The old key's file is made beside its place first: putting it back is a rename, which a full
        disk allows. `path` is the key's file, this node's own when None.
        """
        path = path or cls.paths()[ENTERPRISE_KEY]
        before = path.read_bytes() if path.is_file() else None
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(
            prefix=f".{path.name}.", dir=path.parent, ignore_cleanup_errors=True
        ) as aside:
            kept = Path(aside) / path.name
            if before is not None:
                cls.write(kept, before, PRIVATE_MODE)
            try:
                if key:
                    cls.write(path, key, PRIVATE_MODE)
                else:
                    path.unlink(missing_ok=True)
                yield
            except BaseException:
                if before is None:
                    path.unlink(missing_ok=True)
                else:
                    kept.replace(path)
                raise

    @classmethod
    def _install_accounts(cls, staged: Path, target: Path, key: bytes | None) -> None:
        """The live database and, for a move, its key: both are installed, or neither.

        None for `key` leaves the key file alone.
        """
        new = not target.exists()
        with contextlib.nullcontext() if key is None else cls.enterprise_key_installed(key):
            try:
                cls.sqlite_copy(staged, target, PRIVATE_MODE)
            except BaseException:
                # Only an empty file: another process may have opened and filled it.
                if new and target.is_file() and not target.stat().st_size:
                    target.unlink()
                raise

    @classmethod
    def node_accounts_take(cls, inputs: Mapping[str, Any], target: Path | None = None) -> Answer:
        """Install accounts (or into `target`), updating the enterprise key only for a move."""
        paths = cls.paths()
        move_key = ENTERPRISE_KEY in inputs
        key_path = paths[ENTERPRISE_KEY]
        key = base64.b64decode(str(inputs.get(ENTERPRISE_KEY, "")), validate=True)
        text = str(inputs["accounts"])
        target = target or paths["accounts"]
        if not text:
            if key:
                raise ValueError("enterprise key")
            target.unlink(missing_ok=True)
            if move_key and target == paths["accounts"]:
                key_path.unlink(missing_ok=True)
            return {"ok": True}
        data = base64.b64decode(text, validate=True)
        if len(data) > MAX_ACCOUNTS_BYTES or not data.startswith(b"SQLite format 3\x00"):
            raise ValueError("accounts")
        if key and len(key) != SECRET_KEY_BYTES:
            raise ValueError("enterprise key")
        with tempfile.TemporaryDirectory(prefix="ragon-move-") as work:
            staged = Path(work) / "accounts.db"
            cls.write(staged, data, PRIVATE_MODE)
            try:
                has_setup = move_key and cls.accounts_have_company_sign_in(staged)
                if has_setup and not key:
                    return {"ok": False, "summary": TEXT["company_key_missing"]}
                AccountsCutover.take_over(staged, target)
                # A copy built aside leaves this node's key alone.
                if target == paths["accounts"]:
                    cls._install_accounts(staged, target, key if move_key else None)
                else:
                    cls.sqlite_copy(staged, target, PRIVATE_MODE)
            except sqlite3.DatabaseError as error:
                raise ValueError("accounts") from error
        return {"ok": True, "companySignInCarried": has_setup}

    @classmethod
    def node_take(cls, _inputs: Mapping[str, Any]) -> Answer:
        """Makes this node the primary; returns its public keys and its gate's CA, if it has one.

        Both keys are made here when missing (the JWT key as the accounts service makes it, the
        `admin-ticket` key beside it, mode 0600); neither private key leaves the node.
        """
        from cryptography.hazmat.primitives import serialization

        from dreamference.accounts.accounts_envelope_jwt import AccountsEnvelopeJwt
        from dreamference.accounts.accounts_jwt import AccountsJwt
        from dreamference.node.node_settings import NodeSettings
        from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

        paths = cls.paths()
        AccountsJwt(paths["signingKey"], issuer="")  # the JWT key, as the accounts service makes it
        signer = AccountsEnvelopeJwt.open(paths["signingKey"].parent, "")
        jwt_key = signer.public.public_bytes(
            serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
        ).decode("ascii")
        ticket_key = cls.ticket_public(paths["ticketKey"], paths["ticketPublic"])
        ca = ModelGateTls.directory() / CA_CERT
        ca_pem = ca.read_text(encoding="ascii") if ca.is_file() else ""
        NodeSettings.set_self_primary()
        return {"ok": True, "jwtKey": jwt_key, "ticketKey": ticket_key, "caPem": ca_pem}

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
        """Pins the new primary, the key its envelopes are checked with and its gate's CA.

        With `switch` this node's services follow it too. `pending` in the answer names what did
        not: the node follows the new primary all the same.
        """
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric import rsa

        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_settings import NodeSettings

        primary = str(inputs["primaryId"])
        if not NODE_ID.fullmatch(primary):
            raise ValueError(primary)
        pem = str(inputs["jwtKey"]).encode("ascii")
        if not isinstance(serialization.load_pem_public_key(pem), rsa.RSAPublicKey):
            raise ValueError("jwtKey")
        cls.drop_ca(inputs)
        ca = inputs.get("caPem")
        pending = [] if ca is None else [cls.pin_ca(primary, str(ca))]
        cls.write(cls.paths()["primaryKey"], NodeAdminRuntime.pin_bytes(primary, pem), PUBLIC_MODE)
        NodeSettings.set_pinned_primary(primary)
        NodeSettings.set_pairing("")  # it was the old primary's, and the new one has no record
        if inputs.get("switch"):
            pending.append(cls.switch_role())
        return {"ok": True, "pending": ", ".join(filter(None, pending))}

    @classmethod
    def node_check(cls, inputs: Mapping[str, Any]) -> Answer:
        """What this node follows, which key and CA it pins, whether it has a root helper."""
        from dreamference.accounts.accounts_secondary import AccountsSecondary
        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_leave import NodeLeave
        from dreamference.node.node_settings import NodeSettings

        try:
            NodeLeave.resume_switch()
        except OSError as error:
            return {"ok": False, "summary": str(error)}
        paths = cls.paths()
        pinned = paths["primaryKey"]
        expected = str(inputs.get("jwtKey") or "").encode("ascii")
        primary = NodeSettings.auth_primary()
        follows = None if primary else NodeSettings.pinned_primary()
        key_matches = bool(expected and follows and pinned.exists()) and (
            pinned.read_bytes() == NodeAdminRuntime.pin_bytes(str(follows), expected)
        )
        public = paths["ticketPublic"]
        ca_of = str(inputs.get("caOf") or "")
        if ca_of and not NODE_ID.fullmatch(ca_of):
            raise ValueError(ca_of)
        return {
            "ok": True,
            "caPinned": AccountsSecondary.ca_path(ca_of).is_file() if ca_of else None,
            "steps": [step for step in NODE_STEPS if step not in NOT_HERE or step in cls.WIRED],
            "primary": primary,
            "follows": follows,
            "keyMatches": key_matches,
            "helper": cls.helper_installed(),
            "ticketKey": public.read_text(encoding="ascii").strip()
            if primary and public.exists()
            else "",
            "jwtKey": cls.jwt_public(
                paths["envelopeKey"] if paths["envelopeKey"].exists() else paths["signingKey"]
            )
            if primary
            else "",
            "bridgesRunning": cls.bridges_running(),
            "bridgesSetUp": cls.bridges_set_up(),
        }

    @classmethod
    def node_relay(cls, inputs: Mapping[str, Any]) -> Answer:
        """Signs one node step for a member with this node's key, while it takes the role.

        The old primary asks this (with an envelope it signed) for a member that follows this
        node already, and carries the answer's envelope over its own pairing. Only a node step
        other than the relay, only for another node, and only while this node holds the move's
        copies (from `snapshot` to `seal`) and is the primary.
        """
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_settings import NodeSettings

        if set(inputs) != RELAY_KEYS or not isinstance(inputs["inputs"], dict):
            return {"ok": False, "summary": TEXT["bad_input"]}
        node, action = inputs["node"], inputs["action"]
        if action not in RELAYED:
            return {"ok": False, "summary": TEXT["unknown"]}
        if not isinstance(node, str) or not NODE_ID.fullmatch(node) or node == NodeIdentity.read():
            return {"ok": False, "summary": TEXT["bad_input"]}
        if len(json.dumps(inputs["inputs"])) > SMALL_REQUEST_BYTES:
            return {"ok": False, "summary": TEXT["bad_input"]}
        signing_key = cls.paths()["signingKey"]
        opened = cls.copy_dir(inputs).is_dir()
        if not (opened and NodeSettings.auth_primary() and signing_key.is_file()):
            return {"ok": False, "summary": TEXT["relay_closed"]}
        admin = {"id": f"move-primary:{inputs['move']}", "username": ""}
        return {"ok": True, "envelope": cls.envelope(node, action, inputs["inputs"], admin)}

    @classmethod
    def unit_path(cls, unit: str) -> Path:
        """Where a bridge's user unit is written when it is set up."""
        return Path.home() / ".config" / "systemd" / "user" / unit

    @classmethod
    def systemctl(cls, *arguments: str) -> bool:
        """Runs `systemctl --user` with the arguments; whether it succeeded (the tests' seam)."""
        try:
            done = subprocess.run(
                ["systemctl", "--user", *arguments],
                capture_output=True,
                check=False,
                timeout=SYSTEMCTL_TIMEOUT_S,
            )
        except (OSError, subprocess.TimeoutExpired):
            return False
        return done.returncode == 0

    @classmethod
    def bridges_set_up(cls) -> list[str]:
        """The bridges of BRIDGE_UNITS set up on this node (their unit is written)."""
        return [name for name, unit in BRIDGE_UNITS.items() if cls.unit_path(unit).is_file()]

    @classmethod
    def bridges_running(cls) -> list[str]:
        """The bridges of BRIDGE_UNITS that run on this node now."""
        return [
            name
            for name in cls.bridges_set_up()
            if cls.systemctl("is-active", "--quiet", BRIDGE_UNITS[name])
        ]

    @classmethod
    def bridge_names(cls, inputs: Mapping[str, Any]) -> list[str]:
        """The `bridges` input: a list of names of BRIDGE_UNITS.

        Raises:
            ValueError: Another input or another name.
        """
        names = inputs["bridges"]
        if set(inputs) != {"bridges"} or not isinstance(names, list):
            raise ValueError("bridges")
        if any(name not in BRIDGE_UNITS for name in names):
            raise ValueError("bridges")
        return list(dict.fromkeys(names))

    @classmethod
    def switch(cls, names: Sequence[str], verb: str, back: str) -> str | None:
        """Runs `verb` on each bridge; on a failure runs `back` on the done ones and names it.

        `verb` and `back` are keys of BRIDGE_VERBS.
        """
        done: list[str] = []
        for name in names:
            if not cls.systemctl(*BRIDGE_VERBS[verb], BRIDGE_UNITS[name]):
                for undone in reversed(done):
                    cls.systemctl(*BRIDGE_VERBS[back], BRIDGE_UNITS[undone])
                return TEXT["bridge_failed"].format(bridge=name, verb=verb)
            done.append(name)
        return None

    @classmethod
    def node_bridges_stop(cls, inputs: Mapping[str, Any]) -> Answer:
        """Stops the running bridges, kept under the move id (`{move}`), or the listed ones.

        `{move}` is the old primary's step: what it stops is written to the move's folder first,
        so `bridges-start {move}` starts exactly that again even after a lost answer. `{bridges}`
        undoes the new primary's start. A bridge is turned off as `ragon chat stop` does (stopped
        and disabled, so it stays off at the next boot); a roll back or the next start turns it on.
        """
        if set(inputs) == {"move"}:
            folder = cls.copy_dir(inputs)
            if not folder.is_dir():
                return {"ok": False, "summary": TEXT["missing"]}
            names = cls.bridges_running()
            cls.write(folder / BRIDGES_FILE, json.dumps(names).encode("ascii"), PRIVATE_MODE)
        else:
            names = cls.bridge_names(inputs)
        failed = cls.switch(names, "stop", "start")
        if failed:
            return {"ok": False, "summary": failed}
        return {"ok": True, "bridges": names}

    @classmethod
    def node_bridges_start(cls, inputs: Mapping[str, Any]) -> Answer:
        """Starts the bridges a `bridges-stop {move}` kept, or the listed ones set up here."""
        if set(inputs) == {"move"}:
            kept = cls.copy_dir(inputs) / BRIDGES_FILE
            names = json.loads(kept.read_text(encoding="ascii")) if kept.is_file() else []
            names = cls.bridge_names({"bridges": names})
        else:
            names = cls.bridge_names(inputs)
        absent = [name for name in names if name not in cls.bridges_set_up()]
        if absent:
            return {"ok": False, "summary": TEXT["bridge_absent"].format(bridges=", ".join(absent))}
        failed = cls.switch(names, "start", "stop")
        if failed:
            return {"ok": False, "summary": failed}
        return {"ok": True, "bridges": names}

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
        """The new primary drops the old primary's key and its copies: no other node commands it now.

        `pending` in the answer says what of its services did not follow the role: the seal stands.
        """
        from dreamference.node.node_leave import NodeLeave

        cls.copy_dir(inputs)  # a bad move id is refused before anything changes
        NodeLeave.end_for_primary(cls.paths()["primaryKey"])
        pending = cls.switch_role()
        cls.node_forget(inputs)
        return {"ok": True, "pending": pending}

    @staticmethod
    def switch_role() -> str:
        """Makes this node's services follow the role it has now; what is left to do, or empty."""
        from dreamference.accounts.accounts_migrate import AccountsMigrate

        try:
            return AccountsMigrate.follow_role() or ""
        except OSError as error:
            return str(error) or type(error).__name__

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
    def write(path: Path, data: bytes, mode: int, *, private: bool | None = None) -> None:
        """Writes `data` to `path` atomically, with `mode` from the first byte."""
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, staging = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
        try:
            with os.fdopen(fd, "wb") as handle:
                if hasattr(os, "fchmod"):
                    os.fchmod(handle.fileno(), mode)
                if mode & 0o077 == 0 if private is None else private:
                    set_windows_acl(Path(staging), private=True)  # before any secret byte
                handle.write(data)
                handle.flush()
                os.fsync(handle.fileno())
            Path(staging).replace(path)
        except BaseException:
            Path(staging).unlink(missing_ok=True)
            raise
