"""The gate's side of the FrontDoor: hands model requests to the nodes (specs/DREAMFERENCE_FRONTDOOR.md).

The work is done by `FrontDoor` in `dreamference/node/group_endpoint/front_door.py`. This module
decides whether a request goes there and says it in the gate's terms: who sent it, which headers
the answer gets, which line of used tokens is logged.

A machine without nodes has no list of them (`frontdoor-nodes.json`), or one with no node in it.
There nothing of the FrontDoor is loaded and each request goes the way it always went. That way also
stays for what a node cannot answer or the forwarder cannot carry: a request for an adapter,
old-style `functions` whose answer the gate translates (`ModelGateService.answered_by_node`), a body
above the gate's limit, and a body that is not a JSON object. Such a request takes a seat of the
primary while it runs (`seat`), so the door does not fill the own engine above its cap.

A request of the Messages API is translated by the gate, which hands the result over like a client's
own (`asked_by_gate`) and reads the answer back (`opened`).

The advisor machines are no nodes (R34): `answer_advisor` takes the questions for them at a path of
their own and gives them to `AdvisorPool`, which knows nothing else to send them to.

A benchmark run that holds this machine stops only the own engine (OP31): the door goes on with the
nodes, what would go to the own engine is refused, and the run's own requests go there and nowhere
else. Maintenance holds the own engine in the same way.

Runs inside the gate's container beside `model_gate_service.py`, with a copy of the few modules of
`dreamference.node` that it needs in the folder `frontdoor` (`ModelGate.copy_front_door`).
"""

import asyncio
import contextlib
import http.client
import importlib
import sys
from collections.abc import AsyncIterator, Iterator
from dataclasses import replace
from pathlib import Path
from typing import Any, Final

NODES_FILE: Final[str] = "frontdoor-nodes.json"
PACKAGE_DIR: Final[str] = "frontdoor"
FRONT_DOOR: Final[str] = "dreamference.node.group_endpoint.front_door"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
# `PATHS` of `forward_request.py`, which is loaded only when requests are placed.
MODEL_PATHS: Final[tuple[str, ...]] = ("/v1/responses", "/v1/chat/completions", "/v1/completions")
TOKENIZE_PATH: Final[str] = "/tokenize"
# `STATE_CLOSED` of `model_gate_service.py`, and what its `respond_backend` answers.
CLOSED: Final[str] = "closed"
BACKEND_PATHS: Final[str] = "/backend-api/"
OK: Final[int] = 200
BAD_REQUEST: Final[int] = 400
NOT_FOUND: Final[int] = 404
TOO_LARGE: Final[int] = 413
BAD_GATEWAY: Final[int] = 502
# Where a client asks for the place of its waiting request (R28).
QUEUE_PATH: Final[str] = "/ragon/v1/queue"
# Where a client reaches the cluster's advisor (`DOOR` in ragon-rs/advise/src/client.rs), and the
# two routes below it.
ADVISOR_PATH: Final[str] = "/ragon/v1/advisor"
ADVISOR_POOL: Final[str] = "dreamference.node.group_endpoint.advisor_pool"
CHUNKED: Final[str] = "chunked"
# What the gate reads whole (`BODY_LIMIT` of `model_gate_service.py`).
BODY_LIMIT: Final[int] = 64 << 20
# How often a gate without nodes looks whether there are some now.
FOLLOW_S: Final[float] = 5.0
SCOPE_HEADER: Final[bytes] = b"x-ragon-share-scope"
# `RELAY_HEADER` of `model_gate_service.py`: a relay on this machine names whom it speaks for.
RELAY_HEADER: Final[bytes] = b"x-ragon-peer"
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
        self.pool: Any = None  # the `AdvisorPool`, once a question for an advisor came
        self.problem = ""
        # The requests the own engine got while none were placed: the task that carries each, with
        # its headers, the account's subject, the client's address, and its number once counted.
        self.direct: dict[
            asyncio.Task[Any], tuple[list[tuple[bytes, bytes]], str | None, str, int | None]
        ] = {}

    def close(self) -> None:
        """Stops the checks of the nodes."""
        if self.front is not None:
            self.front.close()

    async def watch(self) -> None:
        """Find the nodes without waiting for a request, so Admin sees their states (R54)."""
        while not self.active():
            await asyncio.sleep(FOLLOW_S)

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
        """Whether the FrontDoor places the requests; it starts the first time there is a reason.

        That is a node, or a cap Admin saved (R55), which counts on a primary without nodes too.
        """
        if self.front is None:
            listed = self.gate.read_json(self.state_dir / NODES_FILE)
            rows = None if listed is None else listed.get("nodes")
            if not (rows and isinstance(rows, dict)) and not self.capped():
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
        if self.direct and self.front.active:
            self.count_direct()  # also when the front door itself saw the reason first
        return bool(self.front.active)

    def goes_direct(
        self, request: tuple[str, str, list[tuple[bytes, bytes]]], subject: str | None, address: str
    ) -> None:
        """Remember a model request of this task that the own engine gets, until the task ends.

        Only while none are placed: placing may begin before it ends, and then it has a seat. What
        goes this way later cannot be placed and takes no counted seat.

        Args:
            request: Its method, path and headers.
            subject: The account's subject, None without a credential.
            address: The client's address.
        """
        method, path, headers = request
        if method == POST and path in MODEL_PATHS and not self.active():
            task = asyncio.current_task()
            if task is not None and task not in self.direct:
                self.direct[task] = (headers, subject, address, None)
                task.add_done_callback(self.direct_over)

    def direct_over(self, task: asyncio.Task[Any]) -> None:
        """A task that `goes_direct` remembered has ended: its seat is free."""
        *_, number = self.direct.pop(task)
        if number is not None:
            self.front.over(number)

    def count_direct(self) -> None:
        """Give each remembered request its seat, as requests are placed from now on."""
        for task, (headers, subject, address, number) in self.direct.items():
            if number is None:
                user = subject or self.module("door_request").anonymous(address)
                number = self.front.runs_already(user, headers)
                self.direct[task] = (headers, subject, address, number)

    def capped(self) -> bool:
        """Whether Admin saved a cap."""
        saved = self.gate.placement.node_settings() or {"user_cap": None, "nodes": {}}
        return bool(saved["user_cap"] or any(row.get("cap") for row in saved["nodes"].values()))

    def has_nodes(self) -> bool:
        """Whether the cluster has nodes."""
        return self.active() and bool(self.front.has_nodes)

    def open_while_held(self, method: str, path: str, framing: tuple[str, int]) -> bool:
        """Whether a request is served although a run holds this machine; arguments as `takes`.

        That is what a node may answer and what the gate answers itself, not the own engine.
        """
        return self.has_nodes() and (
            self.takes(method, path, framing) or path.startswith(BACKEND_PATHS)
        )

    @contextlib.contextmanager
    def seat(self, method: str, path: str) -> Iterator[None]:
        """Counts a request that the own engine answers without the door, while it runs there.

        Args:
            method: The request's method.
            path: Its path, without a query; only one that generates takes a seat.
        """
        if method != POST or not self.active() or path not in self.module("forward_request").PATHS:
            yield
            return
        if asyncio.current_task() in self.direct:
            yield  # placing began just now, and `count_direct` gave it its seat
            return
        with self.front.own_seat():
            yield

    def held(self) -> str:
        """Why the own engine takes no request now, in the gate's words; empty when it does."""
        state = self.gate.state(str(self.state_dir))
        if state["state"] == CLOSED:
            return str(self.gate.refusal(state)["error"]["message"])
        if self.front is not None and not self.front.has_nodes:
            return ""  # maintenance stops no model request then
        maintenance = self.gate.placement.check_maintenance()
        return "" if maintenance is None else str(maintenance.message)

    def load(self) -> Any:  # noqa: ANN401 - the module is loaded only when there are nodes
        """The `FrontDoor` of this gate."""
        module = self.imported(FRONT_DOOR)
        settings = self.gate.placement.node_settings
        front = module.FrontDoor(
            self.own_engine, self.state_dir, self.folder, settings, self.report.report, self.held
        )
        front.remember(self.gate.session_lengths())
        front.hand_keys(self.keys_for)
        return front

    @staticmethod
    def imported(name: str) -> Any:  # noqa: ANN401 - as `load`
        """A module of the FrontDoor, also where only its copied files are."""
        try:
            return importlib.import_module(name)
        except ImportError:  # in the container
            sys.path.append(str(Path(__file__).resolve().parent / PACKAGE_DIR))
            importlib.invalidate_caches()
            return importlib.import_module(name)

    def advisors(self) -> dict[str, Any]:
        """The rows of the advisor machines; empty in a cluster without one."""
        listed = self.gate.read_json(self.state_dir / NODES_FILE) or {}
        rows = listed.get("advisors")
        return rows if isinstance(rows, dict) else {}

    async def answer_advisor(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, bytes],
    ) -> bool:
        """Answers a request for the cluster's advisor; False when it is for something else.

        The user is checked as for a model request. Nothing of the coder's holds it up: no hold, no
        cap and no queue. Without an advisor the client gets a 404, and with one that is down a 502,
        because it takes a 429 or a 503 for an advisor that is busy and would wait.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path and headers.
            context: The client's address and the raw head.
        """
        method, path, headers = request
        address, head = context
        route = path.removeprefix(ADVISOR_PATH)
        if route == path or not route.startswith("/"):
            return False
        framing = self.gate.framing(headers)
        asked = (method, path, address, head, headers)
        if await self.gate.authenticate(reader, writer, asked, framing, False) is None:
            return True
        rows = self.advisors()
        if not rows:
            await self.drain(reader, framing)
            await self.refuse(writer, NOT_FOUND, "no_advisor", "This cluster has no advisor.")
            return True
        module = self.imported(ADVISOR_POOL)
        self.pool = self.pool or module.AdvisorPool(self.folder)
        advisors = self.pool.listed(rows)
        if (method, route) == (GET, module.MODELS_PATH):
            model = await self.pool.model(advisors, module.consult_id(headers))
            if model is None:
                await self.refuse(writer, BAD_GATEWAY, "advisor_down", "The advisor is down.")
            else:
                await self.gate.respond(writer, OK, "OK", {"object": "list", "data": [model]})
        elif advisors and (method, route) == (POST, module.CHAT_PATH):
            await self.ask_advisor(reader, writer, (route, headers, framing), advisors)
        else:
            await self.drain(reader, framing)
            await self.refuse(writer, NOT_FOUND, "not_found", "The advisor has no such route.")
        return True

    async def ask_advisor(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, list[tuple[bytes, bytes]], tuple[str, int]],
        advisors: dict[str, tuple[str, int]],
    ) -> None:
        """Gives one question to the pool.

        Args:
            reader: The client's stream, before the body.
            writer: The client's writer.
            request: The advisor's route, the headers and the body's framing.
            advisors: The advisor machines, at least one.
        """
        route, headers, framing = request
        limit = self.module("advisor_pool").BODY_LIMIT
        body = await self.gate.adapters.read_body(reader, framing, limit)
        if body is None:
            await self.drain(reader, framing)
            await self.refuse(writer, TOO_LARGE, "request_too_large", "The question is too long.")
            return
        try:
            asked = self.module("forward_request").ForwardRequest.build(
                route, headers, body, None, None
            )
        except ValueError as error:
            await self.refuse(writer, BAD_REQUEST, "invalid_request", str(error))
            return
        pool_module = self.module("advisor_pool")
        if consult := pool_module.consult_id(headers):
            asked = replace(asked, headers=(*asked.headers, (pool_module.CONSULT_HEADER, consult)))
        client = self.module("forward_client").ForwardClient(writer)
        gone = asyncio.ensure_future(self.gate.watch_client(reader))
        result = await self.pool.ask(advisors, asked, client, gone)
        if result.failures:
            failed = ", ".join(f"{node} ({kind})" for node, kind in result.failures)
            self.gate.log(f"the advisor failed: {failed}")

    async def drain(self, reader: asyncio.StreamReader, framing: tuple[str, int]) -> None:
        """Drops the body of a refused request, so that its client can read the refusal."""
        if framing[0] == CHUNKED or framing[1]:
            await self.gate.drain_refused_body(reader, self.imported(ADVISOR_POOL).BODY_LIMIT)

    async def refuse(
        self, writer: asyncio.StreamWriter, status: int, code: str, message: str
    ) -> None:
        """Answers with an error in the shape of the model API."""
        kind = "server_error" if status == BAD_GATEWAY else "invalid_request_error"
        error = {"message": message, "type": kind, "param": None, "code": code}
        await self.gate.respond(writer, status, http.client.responses[status], {"error": error})

    def keys_for(self, held: list[str]) -> str:
        """The signing keys a node lacks (`ThinkingKeys.for_node`); empty while the API is off."""
        keys = self.gate.thinking_keys()
        return "" if keys is None else str(keys.for_node(held))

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
        if adapter is not None:
            return None
        began = None
        if self.of_app_server(writer, headers, address):
            began = await self.gate.turns.account(headers)
        if body is None or not self.takes(method, path, ("", len(body))):
            self.goes_direct(request, began[1] if began else subject, address)
            return None
        try:
            asked = self.asked(path, head, body, (subject, address), began and began[1])
        except self.module("forward_request").FilteredToolChoiceError as error:
            code = "invalid_request_error"
            await self.gate.respond(
                writer, BAD_REQUEST, "Bad Request", {"error": {"message": str(error), "type": code}}
            )
            result = self.module("forward_result")
            return result.ForwardResult("", result.REFUSED, BAD_REQUEST, code=code)
        if asked is None:
            return None
        tap = self.gate.answer_tap(method, path, headers)
        tagged = tap is not None
        if tap is not None and (began or subject is not None):
            tap["user"] = began[0] if began else user
        tap = tap or {"carry": b"", "usage": None}  # the routing log counts every request's tokens
        tap["routed"] = True  # that line is the account's count: `end_tap` writes none
        client = self.tapped(writer, self.gate.answer_headers(method, path, headers), tap)
        gone = asyncio.ensure_future(self.gate.watch_client(reader))
        self.gate.benchmark_start()
        succeeded = False
        try:
            result = await self.front.run(asked, client, gone, tap)
            succeeded = (
                result.outcome == self.module("forward_result").FINISHED
                and 200 <= result.status < 300
            )
            return result
        finally:
            self.gate.benchmark_finish(succeeded)
            tap["status"], left = client.status or None, gone.done()
            gone.cancel()
            await asyncio.gather(gone, return_exceptions=True)
            self.gate.end_tap(tap if tagged else None, left=left)

    def tapped(
        self,
        writer: Any,  # noqa: ANN401 - a client's stream or a `GateAnswer`
        extra: list[tuple[str, str]],
        tap: dict[str, Any],
    ) -> Any:  # noqa: ANN401 - as `load`
        """A client whose answer a tap's meter reads along; without one the tap does."""
        meter = tap.get("meter")
        return self.module("tapped_client").TappedClient(
            writer,
            extra,
            (lambda piece: self.gate.feed_usage(tap, piece)) if meter is None else None,
            meter,
        )

    def asked_by_gate(
        self, wire: bytes, caller: tuple[str | None, str], headers: list[tuple[bytes, bytes]]
    ) -> Any:  # noqa: ANN401 - a DoorRequest from the optional nodes module
        """A request the gate made itself, in the FrontDoor's terms; None when no node may answer it.

        Args:
            wire: The request as the own engine would get it.
            caller: The account's subject and the client's address.
            headers: The original client headers, for the placement class only.
        """
        head, _, body = wire.partition(b"\r\n\r\n")
        head += b"\r\n\r\n"
        method, path, _ = self.gate.parse_head(head)
        if method == POST and path == TOKENIZE_PATH:
            # The translated Messages count can be placed. The raw tokenizer stays local.
            if not self.has_nodes() or not 0 < len(body) <= BODY_LIMIT:
                return None
        elif not self.takes(method, path, ("", len(body))):
            return None
        name = self.module("door_request").CLASS_HEADER.encode("ascii")
        if (value := dict(headers).get(name)) is not None:
            head = head[:-2] + name + b": " + value + b"\r\n\r\n"
        return self.asked(path, head, body, caller)

    @contextlib.asynccontextmanager
    async def opened(
        self,
        asked: Any,  # noqa: ANN401
        outer: dict[str, Any] | None = None,
    ) -> AsyncIterator[asyncio.StreamReader]:
        """The answer to a request of `asked_by_gate`, read as one from the own engine.

        Leaving it before the answer's end is what a client's leaving is: the node stops its work.

        Args:
            asked: `asked_by_gate`'s answer.
            outer: The tap of who reads the answer: its account is counted by the routing log here.
        """
        # Without a tap of its reader's, one for the routing log.
        tap: dict[str, Any] = {"carry": b"", "usage": None} if outer is None else outer
        tap["routed"] = True
        end = self.module("gate_answer").GateAnswer()
        client = self.tapped(end, [], tap)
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
            if self.of_app_server(writer, headers, address):
                began = self.gate.turns.waiting(headers)
                user = began[1] if began else user
            named = {name.decode("latin-1"): value.decode("latin-1") for name, value in headers}
            session = self.module("session_key").named_session_key(named, {}, user)
            place = self.front.position(user, session)
            await self.gate.respond(writer, OK, "OK", {"position": place})
        return True

    def of_app_server(
        self, writer: asyncio.StreamWriter, headers: list[tuple[bytes, bytes]], address: str
    ) -> bool:
        """Whether a request comes from this node's own app-server, whose turns the gate knows."""
        return (
            RELAY_HEADER not in dict(headers)
            and self.gate.on_this_machine(writer, address)
            and self.gate.turns.is_app_server(headers)
        )

    def asked(
        self,
        path: str,
        head: bytes,
        body: bytes,
        caller: tuple[str | None, str],
        began: str | None = None,
    ) -> Any:  # noqa: ANN401
        """The request in the FrontDoor's terms; None when no node could answer it.

        `began` is the subject of the account that began the request's turn. The request counts as
        its, and keeps the share scope of who sent it.
        """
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
                path, parsed[2], body, began or subject, scoped.decode("ascii") if scoped else None
            )
        except self.module("forward_request").FilteredToolChoiceError:
            raise  # the client's own fault: `answer` says so
        except (ValueError, RecursionError):
            return None
