"""The gate's side of the FrontDoor: hands model requests to the nodes (specs/DREAMFERENCE_FRONTDOOR.md).

The work is done by `FrontDoor` in `dreamference/node/group_endpoint/front_door.py`. This module
decides whether a request goes there and says it in the gate's terms: who sent it, which headers
the answer gets, which line of used tokens is logged.

A machine without nodes has no list of them (`frontdoor-nodes.json`), or one with no node in it.
There nothing of the FrontDoor is loaded and each request goes the way it always went. That way also
stays for what a node cannot answer or the forwarder cannot carry: a request for an adapter,
old-style `functions` whose answer the gate translates (`ModelGateService.answered_by_node`), a body
above the gate's limit, and a body that is not a JSON object.

A benchmark run that holds this machine stops only the own engine (OP31): the door goes on with the
nodes, what would go to the own engine is refused, and the run's own requests go there and nowhere
else. Maintenance holds the own engine in the same way.

Runs inside the gate's container beside `model_gate_service.py`, with a copy of the few modules of
`dreamference.node` that it needs in the folder `frontdoor` (`ModelGate.copy_front_door`).
"""

import asyncio
import contextlib
import importlib
import sys
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any, Final

NODES_FILE: Final[str] = "frontdoor-nodes.json"
PACKAGE_DIR: Final[str] = "frontdoor"
FRONT_DOOR: Final[str] = "dreamference.node.group_endpoint.front_door"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
# `STATE_CLOSED` of `model_gate_service.py`, and what its `respond_backend` answers.
CLOSED: Final[str] = "closed"
BACKEND_PATHS: Final[str] = "/backend-api/"
OK: Final[int] = 200
NOT_FOUND: Final[int] = 404
# Where a client asks for the place of its waiting request (R28).
QUEUE_PATH: Final[str] = "/ragon/v1/queue"
CHUNKED: Final[str] = "chunked"
# What the gate reads whole (`BODY_LIMIT` of `model_gate_service.py`).
BODY_LIMIT: Final[int] = 64 << 20
SCOPE_HEADER: Final[bytes] = b"x-ragon-share-scope"
# The id of a primary whose own is not known; it is written nowhere.
PRIMARY: Final[str] = "primary"
NODE_FILE: Final[str] = "node.json"

# What `ModelGateService.adapter_request` answers: head, body, and the adapter's id to swap back.
Forward = tuple[bytes, bytes | None, tuple[bytes, bytes] | None]


class ModelGateNodes:
    """Sends the gate's model requests to the cluster's nodes while there are any."""

    def __init__(self, gate: Any, report: Any, folder: Path) -> None:  # noqa: ANN401
        """Set up; nothing is loaded before the cluster has a node.

        Args:
            gate: The `ModelGateService` the clients talk to.
            report: Its `ModelGateReport`, which knows the load of the own engine.
            folder: The folder of the primary's cluster certificates.
        """
        self.gate = gate
        self.report = report
        self.folder = folder
        self.state_dir = Path(gate.state_dir)
        self.front: Any = None
        self.problem = ""

    def close(self) -> None:
        """Stops the checks of the nodes."""
        if self.front is not None:
            self.front.close()

    def takes(self, method: str, path: str, framing: tuple[str, int]) -> bool:
        """Whether the gate must read this request's body, because a node may answer it.

        Args:
            method: The request's method.
            path: Its path, without a query.
            framing: `ModelGateService.framing`'s answer.
        """
        kind, length = framing
        if method != POST or not (kind == CHUNKED or 0 < length <= BODY_LIMIT):
            return False
        return self.active() and path in self.module("forward_request").PATHS

    def active(self) -> bool:
        """Whether the cluster has nodes; the first time it has, the FrontDoor starts."""
        if self.front is None:
            listed = self.gate.read_json(self.state_dir / NODES_FILE)
            rows = None if listed is None else listed.get("nodes")
            if not rows or not isinstance(rows, dict):
                return False
            try:
                self.front = self.load()
            except Exception as error:  # noqa: BLE001 - no fault in here may stop a single box
                if str(error) != self.problem:
                    self.problem = str(error)
                    self.gate.log(f"the nodes are not used: {type(error).__name__}: {error}")
                return False
        if not self.front.active:
            self.front.follow()
        return bool(self.front.active)

    def open_while_held(self, method: str, path: str, framing: tuple[str, int]) -> bool:
        """Whether a request is served although a run holds this machine; arguments as `takes`.

        That is what a node may answer and what the gate answers itself, not the own engine.
        """
        return self.takes(method, path, framing) or (
            path.startswith(BACKEND_PATHS) and self.active()
        )

    def held(self) -> str:
        """Why the own engine takes no request now, in the gate's words; empty when it does."""
        state = self.gate.state(str(self.state_dir))
        if state["state"] == CLOSED:
            return str(self.gate.refusal(state)["error"]["message"])
        maintenance = self.gate.placement.check_maintenance()
        return "" if maintenance is None else str(maintenance.message)

    def load(self) -> Any:  # noqa: ANN401 - the module is loaded only when there are nodes
        """The `FrontDoor` of this gate."""
        try:
            module = importlib.import_module(FRONT_DOOR)
        except ImportError:  # in the container
            sys.path.append(str(Path(__file__).resolve().parent / PACKAGE_DIR))
            importlib.invalidate_caches()
            module = importlib.import_module(FRONT_DOOR)
        settings = self.gate.placement.node_settings
        return module.FrontDoor(
            self.own_engine, self.state_dir, self.folder, settings, self.report.report, self.held
        )

    @staticmethod
    def module(name: str) -> Any:  # noqa: ANN401 - as `load`
        """A module beside the FrontDoor's, once that is loaded."""
        return importlib.import_module(f"{FRONT_DOOR.rpartition('.')[0]}.{name}")

    def own_engine(self) -> Any:  # noqa: ANN401 - a `ForwardNode`
        """The engine behind this gate, as the forwarder reaches it."""
        node = self.gate.read_json(self.state_dir / NODE_FILE) or {}
        adapters = self.gate.adapters
        key = adapters.key() if adapters.listing() is not None else None
        return self.module("forward_node").ForwardNode(
            str(node.get("node_id") or PRIMARY),
            *self.gate.upstream,
            marks_every_s=None,
            local=True,
            engine_key=key or "",
        )

    async def answer(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        caller: tuple[str, str | None, str],
        forward: Forward,
    ) -> Any:  # noqa: ANN401 - as `load`
        """Answers a request that the gate let through, from one of the nodes or the own engine.

        Args:
            reader: The client's stream; its body was read.
            writer: The client's writer.
            request: Method, path and headers.
            caller: The display name, the account's subject (None without a credential) and the
                client's address.
            forward: `ModelGateService.adapter_request`'s answer.

        Returns:
            The `ForwardResult`, or None when the request must go the way it goes without nodes;
            nothing was done then.
        """
        method, path, headers = request
        user, subject, address = caller
        head, body, adapter = forward
        if body is None or adapter is not None or not self.takes(method, path, ("", len(body))):
            return None
        asked = self.asked(path, head, body, (subject, address))
        if asked is None:
            return None
        tap = self.gate.answer_tap(method, path, headers)
        tagged = tap is not None
        if tap is not None and subject is not None:
            tap["user"] = user
        tap = tap or {"carry": b"", "usage": None}  # the routing log counts every request's tokens
        meter = tap.get("meter")
        client = self.module("tapped_client").TappedClient(
            writer,
            self.gate.answer_headers(method, path, headers),
            lambda piece: self.gate.feed_usage(tap, piece),
            meter if meter is not None and meter.stream else None,
        )
        gone = asyncio.ensure_future(self.gate.watch_client(reader))
        try:
            return await self.front.run(asked, client, gone, tap)
        finally:
            tap["status"], left = client.status or None, gone.done()
            gone.cancel()
            await asyncio.gather(gone, return_exceptions=True)
            self.gate.end_tap(tap if tagged else None, left=left)

    def asked_by_gate(self, wire: bytes, caller: tuple[str | None, str]) -> Any:  # noqa: ANN401
        """A request the gate made itself, in the FrontDoor's terms; None when no node may answer it.

        Args:
            wire: The request as the own engine would get it.
            caller: The account's subject and the client's address.
        """
        head, _, body = wire.partition(b"\r\n\r\n")
        head += b"\r\n\r\n"
        method, path, _ = self.gate.parse_head(head)
        return (
            self.asked(path, head, body, caller)
            if self.takes(method, path, ("", len(body)))
            else None
        )

    @contextlib.asynccontextmanager
    async def opened(self, asked: Any) -> AsyncIterator[asyncio.StreamReader]:  # noqa: ANN401
        """The answer to a request of `asked_by_gate`, read as one from the own engine.

        Leaving it before the answer's end is what a client's leaving is: the node stops its work.
        """
        tap: dict[str, Any] = {"carry": b"", "usage": None}  # for the routing log
        end = self.module("gate_answer").GateAnswer()
        client = self.module("tapped_client").TappedClient(
            end, (), lambda piece: self.gate.feed_usage(tap, piece)
        )
        gone: asyncio.Future[None] = asyncio.get_running_loop().create_future()
        run = asyncio.ensure_future(self.front.run(asked, client, gone, tap))
        run.add_done_callback(lambda _: end.reader.feed_eof())
        try:
            yield end.reader
        finally:
            if not end.ended:
                gone.set_result(None)
            await asyncio.gather(run, return_exceptions=True)

    async def answer_queue(
        self,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        caller: tuple[str, bytes],
    ) -> bool:
        """Tells a client the place in the queue of its own waiting request, and nothing else (R29).

        The client names the request by the session headers it sent with it. The credential is
        checked as for a model request, so the caller is the same user. Without nodes there is no
        queue, and the client stops asking at the 404.

        Args:
            writer: The client's writer.
            request: Method, path and headers.
            caller: The client's address and the raw head.

        Returns:
            bool: True when the request was for the queue and was answered here.
        """
        method, path, headers = request
        if method != GET or path.split("?", 1)[0] != QUEUE_PATH:
            return False
        address, head = caller
        checked = await self.gate.auth.check(head, POST, "/v1/responses", headers)
        refused = checked.get("body")
        if refused is not None:
            await self.gate.respond(writer, checked["status"], "Unauthorized", refused)
        elif not self.active():
            error = {"message": "This primary has no queue.", "code": "no_queue"}
            await self.gate.respond(writer, NOT_FOUND, "Not Found", {"error": error})
        else:
            user = checked.get("sub") or self.module("door_request").anonymous(address)
            named = {name.decode("latin-1"): value.decode("latin-1") for name, value in headers}
            session = self.module("session_key").named_session_key(named, {}, user)
            place = self.front.position(user, session)
            await self.gate.respond(writer, OK, "OK", {"position": place})
        return True

    def asked(self, path: str, head: bytes, body: bytes, caller: tuple[str | None, str]) -> Any:  # noqa: ANN401
        """The request in the FrontDoor's terms; None when no node could answer it."""
        subject, address = caller
        module = self.module("door_request")
        parsed = self.gate.parse_head(head)
        scoped = dict(parsed[2]).get(SCOPE_HEADER)
        if subject is None:
            subject = module.anonymous(address)
            if scoped:  # as it came from the client: a node gets only a derived one
                scoped = dict(self.gate.parse_head(self.gate.scope_head(head, subject))[2]).get(
                    SCOPE_HEADER
                )
        try:
            return module.DoorRequest.build(
                path, parsed[2], body, subject, scoped.decode("ascii") if scoped else None
            )
        except (ValueError, RecursionError):
            return None
