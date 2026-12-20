"""The primary's paused nodes for the router (owner ruling S25), one registry per gate.

A node that drops out pauses its sessions for every client of the primary, not only for the
connection that noticed. This registry is the one place that knows it:

- which nodes are paused, since when and why (one `since` for every client);
- the last list rows each account saw from a node, per list query, so `thread/list` can keep
  showing a paused node's sessions (the node cannot answer; the router marks the rows);
- the input held for a paused node (thread-scoped requests only), with the account and the
  connection that sent it and that connection's `initialize`, so it survives the client going
  away and the gate restarting. It is delivered on a connection of the same account only.

Approval answers are never stored here: a restarted node must never get an answer to a request
it no longer has (the router keeps them in memory, matched by fingerprint).

The state is written to `paused.json` (0600) in the gate's state directory, beside but separate
from `pause.json` (the gate's own maintenance pause). A file that cannot be read is set aside and
the registry starts empty; a write that fails leaves the state in memory. Stdlib only; it is staged
beside the gate's service like `model_gate_router.py`.
"""

import contextlib
import itertools
import json
import os
import secrets
import time
from pathlib import Path
from typing import Any, Final

INIT_NAME: Final[str] = "init"
FILE_NAME: Final[str] = "paused.json"
RUNTIME_DIR: Final[str] = "runtime"
VERSION: Final[int] = 1
MAX_ROWS: Final[int] = 200
MAX_QUERIES: Final[int] = 4096
MAX_HELD_BYTES: Final[int] = 8 * 1024 * 1024
MAX_ACCOUNT_BYTES: Final[int] = 2 * 1024 * 1024


class PauseRegistry:
    """Paused nodes, their last list rows and the input held for them; persisted when a path is set."""

    def __init__(self, state_dir: str | None) -> None:
        """Loads `paused.json` from the state directory; None keeps everything in memory."""
        self.path = self.state_path(Path(state_dir)) if state_dir else None
        self.nodes: dict[str, dict[str, Any]] = {}
        self.rows: dict[tuple[str, str, str], list[Any]] = {}
        self.held: list[dict[str, Any]] = []
        self.clients: dict[str, dict[str, Any]] = {}
        self.live: set[str] = set()
        self.problem: str | None = None
        self.numbers = itertools.count(1)
        self.load()

    @staticmethod
    def state_path(state_dir: Path) -> Path:
        """`paused.json` in the writable `runtime` folder when the gate has one (its root is `:ro`)."""
        sub = state_dir / RUNTIME_DIR
        return (sub if sub.is_dir() and not sub.is_symlink() else state_dir) / FILE_NAME

    # -- paused nodes ------------------------------------------------------------------------

    def since(self, node_id: str) -> float | None:
        """When the node was found unreachable; None when it is not paused."""
        entry = self.nodes.get(node_id)
        return entry["since"] if entry is not None else None

    def paused(self) -> frozenset[str]:
        """Every paused node."""
        return frozenset(self.nodes)

    def pause(self, node_id: str, since: float, reason: str) -> float:
        """Pauses a node (once); the answer is the `since` every client shows."""
        entry = self.nodes.get(node_id)
        if entry is not None:
            return entry["since"]
        self.nodes[node_id] = {"since": since, "reason": reason}
        self.save()
        return since

    def clear(self, node_id: str) -> None:
        """The node answered again; its held input stays until it is delivered."""
        if self.nodes.pop(node_id, None) is not None:
            self.save()

    # -- list rows ---------------------------------------------------------------------------

    def remember(
        self, account: str, node_id: str, query: str, page: tuple[list[Any], bool]
    ) -> None:
        """Keeps the rows a node gave an account for a list query, merged by thread id.

        `page` is the rows and whether they are the node's whole list (a first page with no
        next one): that replaces what was kept, any other page adds to it.
        """
        items, whole = page
        key = (account, node_id, query)
        kept = [] if whole else self.rows.pop(key, [])
        self.rows.pop(key, None)
        fresh = {self.identity(item) for item in items}
        merged = [*items, *(item for item in kept if self.identity(item) not in fresh)]
        if len(self.rows) >= MAX_QUERIES:
            self.rows.pop(next(iter(self.rows)))
        self.rows[key] = merged[:MAX_ROWS]
        if node_id in self.nodes:
            self.save()

    @staticmethod
    def identity(item: Any) -> str:  # noqa: ANN401
        """A row's thread id: the row itself in `thread/loaded/list`, its `id` in `thread/list`."""
        return str(item.get("id")) if isinstance(item, dict) else str(item)

    def rows_of(self, account: str, node_id: str, query: str) -> list[Any]:
        """The rows an account last saw from a node for a list query."""
        return list(self.rows.get((account, node_id, query), []))

    # -- held input --------------------------------------------------------------------------

    def hold(
        self,
        who: tuple[str, str],
        call: tuple[str, str, dict[str, Any]],
        init: Any,  # noqa: ANN401
    ) -> str | None:
        """Keeps one request for a paused node; its token, or None when the store is full.

        Args:
            who: The account and the connection that sent it.
            call: The node, the method and the params.
            init: That connection's `initialize` params (replayed by whoever delivers it).
        """
        account, conn = who
        node_id, method, params = call
        size = len(json.dumps(params, separators=(",", ":")))
        mine = sum(entry["size"] for entry in self.held if entry["account"] == account)
        total = sum(entry["size"] for entry in self.held)
        if mine + size > MAX_ACCOUNT_BYTES or total + size > MAX_HELD_BYTES:
            return None
        token = f"{secrets.token_hex(8)}-{next(self.numbers)}"
        self.held.append(
            {
                "token": token,
                "account": account,
                "conn": conn,
                "node": node_id,
                "method": method,
                "params": params,
                "size": size,
            }
        )
        if isinstance(init, dict):
            self.clients.setdefault(conn, init)
        self.save()
        return token

    def take(self, token: str) -> dict[str, Any] | None:
        """Removes one held request (it is being delivered); written before it is sent."""
        entry = next((item for item in self.held if item["token"] == token), None)
        if entry is None:
            return None
        init = self.clients.get(entry["conn"])
        self.held.remove(entry)
        self.save()
        # The write above dropped the handshake of a connection with nothing else held; the copy
        # carries it, so a failed delivery can restore it (`put_back`).
        return {**entry, "init": init} if isinstance(init, dict) else entry

    def put_back(self, entry: dict[str, Any]) -> None:
        """Returns a request whose delivery failed before it was sent, ahead of its successors."""
        init = entry.get("init")
        entry = {name: value for name, value in entry.items() if name != INIT_NAME}
        if isinstance(init, dict):
            self.clients.setdefault(entry["conn"], init)
        self.held.insert(0, entry)
        self.save()

    def waiting(self, conn: str, node_id: str) -> list[dict[str, Any]]:
        """The requests a connection left for a node, in order."""
        return [dict(e) for e in self.held if e["conn"] == conn and e["node"] == node_id]

    def orphans(self, account: str) -> list[tuple[str, str]]:
        """The (connection, node) pairs of an account whose connection is gone, in order."""
        found: list[tuple[str, str]] = []
        for entry in self.held:
            pair = (entry["conn"], entry["node"])
            if entry["account"] == account and entry["conn"] not in self.live and pair not in found:
                found.append(pair)
        return found

    def initialize_of(self, conn: str) -> dict[str, Any] | None:
        """The `initialize` params of a connection that left input behind."""
        return self.clients.get(conn)

    def attach(self, conn: str) -> None:
        """A connection is serving; its held input is its own to deliver."""
        self.live.add(conn)

    def detach(self, conn: str) -> bool:
        """A connection is gone; True when it left input behind."""
        self.live.discard(conn)
        return any(entry["conn"] == conn for entry in self.held)

    # -- the file ----------------------------------------------------------------------------

    def snapshot(self) -> dict[str, Any]:
        """What is written: paused nodes, their rows, held input and the handshakes it needs."""
        conns = {entry["conn"] for entry in self.held}
        return {
            "version": VERSION,
            "nodes": self.nodes,
            "rows": [
                {"account": key[0], "node": key[1], "query": key[2], "items": items}
                for key, items in self.rows.items()
                if key[1] in self.nodes
            ],
            "held": self.held,
            "clients": {conn: init for conn, init in self.clients.items() if conn in conns},
        }

    def save(self) -> None:
        """Writes the state atomically, 0600; a failure keeps it in memory and is noted."""
        self.clients = {
            k: v for k, v in self.clients.items() if any(e["conn"] == k for e in self.held)
        }
        if self.path is None:
            return
        temporary = self.path.with_name(f".{FILE_NAME}.{os.getpid()}.tmp")
        try:
            body = json.dumps(self.snapshot(), separators=(",", ":")).encode()
            descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(descriptor, "wb") as handle:
                if hasattr(
                    os, "fchmod"
                ):  # Windows has none: the file's folder ACL keeps it private
                    os.fchmod(handle.fileno(), 0o600)
                handle.write(body)
                handle.flush()
                os.fsync(handle.fileno())
            temporary.replace(self.path)
            self.problem = None
        except (OSError, TypeError, ValueError) as error:
            self.problem = f"paused.json not written: {error}"
            with contextlib.suppress(OSError):
                temporary.unlink()

    def load(self) -> None:
        """Reads the file; one that is not usable is renamed aside and nothing is loaded."""
        if self.path is None or not self.path.exists():
            return
        try:
            body = json.loads(self.path.read_text())
            nodes, rows, held, clients = self.parsed(body)
        except (OSError, ValueError, TypeError, KeyError, RecursionError) as error:
            aside = self.path.with_name(f"{FILE_NAME}.bad-{int(time.time())}")
            with contextlib.suppress(OSError):
                self.path.replace(aside)
            self.problem = f"paused.json was not usable ({error}); kept as {aside.name}"
            return
        self.nodes, self.rows, self.held, self.clients = nodes, rows, held, clients

    @classmethod
    def parsed(cls, body: Any) -> tuple[dict, dict, list, dict]:  # noqa: ANN401
        """The checked parts of the file.

        Raises:
            ValueError: For anything that is not the shape this module writes.
        """
        if not isinstance(body, dict) or body.get("version") != VERSION:
            msg = "unknown version"
            raise ValueError(msg)
        nodes = {
            str(name): {"since": float(entry["since"]), "reason": str(entry["reason"])}
            for name, entry in dict(body["nodes"]).items()
        }
        rows = {
            (str(row["account"]), str(row["node"]), str(row["query"])): list(row["items"])
            for row in list(body["rows"])
        }
        text = ("token", "account", "conn", "node", "method")
        held = [dict(entry) for entry in list(body["held"])]
        for entry in held:
            if not all(isinstance(entry.get(name), str) for name in text):
                msg = "bad held entry"
                raise ValueError(msg)
            if not isinstance(entry.get("params"), dict) or type(entry.get("size")) is not int:
                msg = "bad held entry"
                raise ValueError(msg)
        clients = {str(k): dict(v) for k, v in dict(body["clients"]).items()}
        return nodes, rows, held, clients
