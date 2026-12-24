"""The model gate's spans of one generation request (specs/DREAMFERENCE_OBSERVABILITY.md O2, O3).

`gate.request` lasts from the request's head to the end of its answer. Its children are `gate.route`,
the gate's own checks and choices, and `gate.forward`, from the connection to the engine to the end of
the engine's answer. `gate.forward` is named to the engine in `traceparent`. When the cluster's nodes
answer, it lasts from the choice of a node to the end of the answer, and no node is told of the trace.

A `traceparent` of the client is continued only when the client is a process of the gate's own account
on this machine, which the kernel says; every other request starts a trace of its own.

Staged beside the gate's service and loaded only while `[features] telemetry` is on; stdlib only.
"""

import asyncio
import importlib
import ipaddress
import os
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from dreamference.config import telemetry_producer
    from dreamference.config.telemetry_producer import Context, TelemetryProducer
else:
    try:
        telemetry_producer = importlib.import_module("dreamference.config.telemetry_producer")
    except ImportError:  # in the container, where the files lie side by side
        telemetry_producer = importlib.import_module("telemetry_producer")

CARRIER: Final[bytes] = b"traceparent"
CARRIERS: Final[frozenset[bytes]] = frozenset({CARRIER, b"tracestate", b"baggage"})
SOCKET_TABLES: Final[tuple[str, ...]] = ("/proc/net/tcp", "/proc/net/tcp6")
UID_FIELD: Final[int] = 7
HTTP_BAD_REQUEST: Final[int] = 400
HTTP_SERVER_ERROR: Final[int] = 500
KINDS: Final[dict[int, str]] = {
    401: telemetry_producer.NOT_AUTHORIZED,
    403: telemetry_producer.NOT_AUTHORIZED,
    429: telemetry_producer.RESOURCE_EXHAUSTED,
    503: telemetry_producer.UNAVAILABLE,
}

# Outcomes of `dreamference/node/group_endpoint/forward_result.py`, which is not
# beside this file in the gate's container.
FINISHED: Final[str] = "finished"
CLIENT_GONE: Final[str] = "client-gone"

# What the cluster's nodes made of a request that they did not finish and the client did not leave.
NODE_ENDINGS: Final[dict[str, tuple[str, str | None]]] = {
    "cut": (telemetry_producer.ERROR, telemetry_producer.UPSTREAM_ERROR),
    "failed": (telemetry_producer.ERROR, telemetry_producer.UNAVAILABLE),
    "no-link": (telemetry_producer.ERROR, telemetry_producer.UNAVAILABLE),
    "refused": (telemetry_producer.REFUSED, None),
}


class ModelGateTrace:
    """The spans of one request; what nobody reports ended because the client went away."""

    def __init__(self, producer: "TelemetryProducer", parent: "Context | None") -> None:
        """Start `gate.request` and `gate.route`.

        Args:
            producer: The gate's way to the writer.
            parent: The trusted caller's span, or None for a new trace.
        """
        self.producer = producer
        self.parent = parent
        self.request = producer.context(parent)
        self.started = self.now()
        self.step = "gate.route"
        self.own = producer.context(self.request)
        self.step_started = self.started
        self.status: int | None = None
        self.ending: tuple[str, str | None] = (telemetry_producer.DISCONNECTED, None)

    @classmethod
    def load(cls, directory: str) -> "TelemetryProducer":
        """The gate's producer, for the writer whose directory is `directory`."""
        return telemetry_producer.TelemetryProducer("gate", Path(directory))

    @classmethod
    async def begin(
        cls,
        producer: "TelemetryProducer",
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
    ) -> "ModelGateTrace":
        """Take in a request: as a child of the span a trusted caller names, else in a new trace."""
        named = [value for name, value in headers if name == CARRIER]
        parent = producer.parse(named[0].decode("latin-1")) if len(named) == 1 else None
        if parent is not None and not await asyncio.to_thread(
            cls.same_account, writer.get_extra_info("peername"), writer.get_extra_info("sockname")
        ):
            parent = None
        return cls(producer, parent)

    @classmethod
    def same_account(cls, peer: Any, own: Any) -> bool:  # noqa: ANN401 - socket addresses
        """Whether the client's end of a connection is a socket of the gate's account on this machine.

        Linux only: elsewhere no caller is trusted. The gate's container shares the machine's network.
        """
        if not sys.platform.startswith("linux"):
            return False
        try:
            ends = [
                {f"{address}:{end[1]:04X}" for address in cls.table_addresses(end[0])}
                for end in (peer, own)
            ]
            sockets = [
                line.split()
                for table in SOCKET_TABLES
                for line in Path(table).read_text(encoding="ascii").splitlines()[1:]
            ]
            owners = [
                int(fields[UID_FIELD])
                for fields in sockets
                if fields[1] in ends[0] and fields[2] in ends[1]
            ]
        except (OSError, ValueError, IndexError, TypeError):
            return False
        return owners == [os.getuid()]

    @classmethod
    def table_addresses(cls, address: str) -> tuple[str, ...]:
        """An address as the kernel's tables write it: in words of the machine's byte order."""
        parsed = ipaddress.ip_address(address)
        forms = [parsed.packed]
        if isinstance(parsed, ipaddress.IPv4Address):
            forms.append(bytes(10) + b"\xff\xff" + parsed.packed)
        return tuple(
            "".join(
                f"{int.from_bytes(form[at : at + 4], sys.byteorder):08X}"
                for at in range(0, len(form), 4)
            )
            for form in forms
        )

    @classmethod
    def now(cls) -> tuple[int, int]:
        """UTC Unix time and the monotonic clock, in nanoseconds."""
        return time.time_ns(), time.monotonic_ns()

    def refused(self) -> None:
        """The gate answered the request itself."""
        self.ending = (telemetry_producer.REFUSED, None)

    def forwarding(self, head: bytes) -> bytes:
        """End the routing and start `gate.forward`.

        Args:
            head: The request's head for the engine.

        Returns:
            bytes: The head with this span as the only trace it names.
        """
        self.close((telemetry_producer.OK, None))
        self.step = "gate.forward"
        self.own = self.producer.context(self.request)
        self.step_started = self.now()
        lines = [
            line
            for line in head.split(b"\r\n")
            if line.partition(b":")[0].strip().lower() not in CARRIERS
        ]
        lines.insert(1, CARRIER + b": " + self.producer.header(self.own).encode("ascii"))
        return b"\r\n".join(lines)

    def unreachable(self) -> None:
        """The engine took no connection."""
        self.ending = (telemetry_producer.ERROR, telemetry_producer.UNAVAILABLE)

    def answered(self, status: int) -> None:
        """The head of the engine's answer came."""
        self.status = status

    def copied(self, copy: asyncio.Task[None]) -> None:
        """The connection is over; `copy` moved the engine's answer to the client."""
        if not copy.done() or copy.cancelled():
            return
        if copy.exception() is not None:
            if self.status is None:
                self.ending = (telemetry_producer.ERROR, telemetry_producer.UPSTREAM_ERROR)
            return
        self.ending = self.by_status(self.status or HTTP_SERVER_ERROR)

    def by_node(self, outcome: str, status: int) -> None:
        """The cluster's nodes had the request, and the client has its answer or its error.

        Args:
            outcome: How it ended (`dreamference/node/group_endpoint/forward_result.py`).
            status: The HTTP status the client got.
        """
        if outcome == FINISHED:
            self.ending = self.by_status(status)
        elif outcome != CLIENT_GONE:
            self.ending = NODE_ENDINGS[outcome]

    @classmethod
    def by_status(cls, status: int) -> tuple[str, str | None]:
        """How a whole answer with this status ended the request."""
        if status < HTTP_BAD_REQUEST:
            return telemetry_producer.OK, None
        other = (
            telemetry_producer.INVALID_REQUEST
            if status < HTTP_SERVER_ERROR
            else telemetry_producer.UPSTREAM_ERROR
        )
        return telemetry_producer.ERROR, KINDS.get(status, other)

    def close(self, ending: tuple[str, str | None]) -> None:
        """Record the step that is open."""
        ts, start = self.step_started
        self.producer.span(
            self.step, (self.own, self.request), (ts, time.monotonic_ns() - start), ending
        )

    def finish(self) -> None:
        """Record the open step and the request; the connection is closed."""
        self.close(self.ending)
        ts, start = self.started
        self.producer.span(
            "gate.request",
            (self.request, self.parent),
            (ts, time.monotonic_ns() - start),
            self.ending,
        )
