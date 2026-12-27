"""The Python side of the local telemetry writer (specs/DREAMFERENCE_OBSERVABILITY.md O1-O4, §2.1).

A producer queues finished spans and one thread sends them to the writer's Unix socket, each as a
length and an OTLP JSON object, in the form of `ragon-rs/log/src/telemetry/otlp.rs`. Nothing here
waits for the writer: a full queue or a missing writer drops the record and counts it. A span takes
registered names, generated IDs, times and words of closed lists, and has no parameter for any other
text.

Imported only while `[features] telemetry` is on. The model gate carries a copy into its container and
runs it there without the package, so this file uses the standard library only.
"""

import json
import re
import secrets
import socket
import threading
import time
from collections import Counter, deque
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

# The version of an OTLP scope is that of the records' schema.
SCHEMA_VERSION: Final[str] = "1"
OPERATIONS: Final[dict[str, frozenset[str]]] = {
    "gate": frozenset({"gate.request", "gate.route", "gate.forward"}),
    "admin": frozenset({"admin.command"}),
}
OK: Final[str] = "ok"
ERROR: Final[str] = "error"
CANCELLED: Final[str] = "cancelled"
DISCONNECTED: Final[str] = "disconnected"
REFUSED: Final[str] = "refused"
OUTCOMES: Final[frozenset[str]] = frozenset(
    {OK, ERROR, CANCELLED, DISCONNECTED, REFUSED, "timeout"}
)
# OTLP has no word for a span that was cancelled, which is no error; every other end is one.
STATUS: Final[dict[str, dict[str, int]]] = {OK: {"code": 1}, CANCELLED: {}}
INVALID_REQUEST: Final[str] = "invalid_request"
NOT_AUTHORIZED: Final[str] = "not_authorized"
UNAVAILABLE: Final[str] = "unavailable"
RESOURCE_EXHAUSTED: Final[str] = "resource_exhausted"
UPSTREAM_ERROR: Final[str] = "upstream_error"
INTERNAL: Final[str] = "internal"
ERROR_KINDS: Final[frozenset[str]] = frozenset(
    {INVALID_REQUEST, NOT_AUTHORIZED, UNAVAILABLE, RESOURCE_EXHAUSTED, UPSTREAM_ERROR, INTERNAL}
)
# The integers of OTLP have a sign: a reader drops the whole message that holds a larger one.
NUMBER_MAX: Final[int] = (1 << 63) - 1
CUMULATIVE: Final[int] = 2
# The limits of ragon-rs/log/src/telemetry/mod.rs.
QUEUE_MAX_RECORDS: Final[int] = 256
QUEUE_MAX_BYTES: Final[int] = 64 * 1024
QUEUE_FULL: Final[str] = "queue_full"
STALLED_S: Final[float] = 1.0
RETRY_S: Final[float] = 1.0
TRACEPARENT: Final[re.Pattern[str]] = re.compile(r"00-([0-9a-f]{32})-([0-9a-f]{16})-[0-9a-f]{2}")

# A trace ID and a span ID, as lower-case hex.
Context = tuple[str, str]


class TelemetryProducer:
    """One component's way to the writer."""

    def __init__(self, component: str, directory: Path) -> None:
        """Start the sending thread.

        Args:
            component: A component of `OPERATIONS`.
            directory: The writer's directory, which holds one socket for each component.
        """
        self.operations = OPERATIONS[component]
        self.component = component
        self.path = directory / f"{component}.sock"
        self.queue: deque[bytes] = deque()
        self.queued = 0
        # What was dropped since the start, told under a name of this producer's own.
        self.dropped: Counter[str] = Counter()
        self.producer = secrets.token_hex(8)
        # Whether `dropped` holds more than the present connection was told.
        self.untold = False
        self.sending = False
        self.changed = threading.Condition()
        self.wire: socket.socket | None = None
        self.retry_at = 0.0
        threading.Thread(target=self._send, name="telemetry-send", daemon=True).start()

    @classmethod
    def parse(cls, header: str) -> Context | None:
        """Read a version-00 `traceparent`; None for anything else, two values in one included."""
        match = TRACEPARENT.fullmatch(header)
        if match is None or not int(match[1], 16) or not int(match[2], 16):
            return None
        return match[1], match[2]

    @classmethod
    def header(cls, context: Context) -> str:
        """Return the `traceparent` that names `context` as the parent."""
        return f"00-{context[0]}-{context[1]}-01"

    @classmethod
    def context(cls, parent: Context | None = None) -> Context:
        """Make the IDs of a new span: in the trace of `parent`, else in a new trace."""
        return parent[0] if parent else cls._random(16), cls._random(8)

    @classmethod
    def _random(cls, size: int) -> str:
        while not int(value := secrets.token_hex(size), 16):
            pass
        return value

    def span(
        self,
        operation: str,
        contexts: tuple[Context, Context | None],
        times: tuple[int, int],
        ending: tuple[str, str | None],
    ) -> bool:
        """Queue one finished span and return at once.

        Args:
            operation: An operation registered for this component.
            contexts: The span's own IDs and its parent's.
            times: The start as UTC Unix time and the elapsed monotonic time, in nanoseconds.
            ending: One of `OUTCOMES`, and one of `ERROR_KINDS` or None.

        Returns:
            bool: False when the record was dropped: an unregistered word, or a full queue.
        """
        (own, parent), (start, elapsed), (outcome, kind) = contexts, times, ending
        known = operation in self.operations and outcome in OUTCOMES
        if not known or (kind is not None and (kind not in ERROR_KINDS or outcome == OK)):
            return False
        attributes = [self._attribute("ragon.outcome", outcome)]
        if kind is not None:
            attributes.append(self._attribute("ragon.error_kind", kind))
        record: dict[str, Any] = {
            "traceId": own[0],
            "spanId": own[1],
            "name": operation,
            "kind": 1,
            "startTimeUnixNano": str(start),
            "endTimeUnixNano": str(start + elapsed),
            "attributes": attributes,
            "status": STATUS.get(outcome, {"code": 2}),
        }
        if parent is not None:
            record["parentSpanId"] = parent[1]
        scoped = {"scope": self._scope(f"ragon.{self.component}"), "spans": [record]}
        frame = self._frame(
            {"resourceSpans": [{"resource": self._resource(), "scopeSpans": [scoped]}]}
        )
        with self.changed:
            full = (
                len(self.queue) >= QUEUE_MAX_RECORDS or self.queued + len(frame) > QUEUE_MAX_BYTES
            )
            if full:
                self._drop(QUEUE_FULL)
            else:
                self.queue.append(frame)
                self.queued += len(frame)
            self.changed.notify_all()
        return not full

    def flush(self, timeout: float) -> bool:
        """Wait until the queue was sent or dropped, for the end of a process only.

        Args:
            timeout: The longest wait in seconds.

        Returns:
            bool: Whether the queue is empty.
        """
        with self.changed:
            return self.changed.wait_for(lambda: not self.queue and not self.sending, timeout)

    @classmethod
    def _attribute(cls, key: str, word: str) -> dict[str, Any]:
        return {"key": key, "value": {"stringValue": word}}

    @classmethod
    def _scope(cls, name: str) -> dict[str, str]:
        return {"name": name, "version": SCHEMA_VERSION}

    @classmethod
    def _resource(cls, *more: dict[str, Any]) -> dict[str, Any]:
        return {"attributes": [cls._attribute("service.name", "ragon"), *more]}

    def _report(self, dropped: Mapping[str, int]) -> bytes:
        """The frame of the totals since the start, a cumulative sum under this producer's name."""
        points = [
            {
                "attributes": [self._attribute("ragon.reason", reason)],
                "asInt": str(min(count, NUMBER_MAX)),
            }
            for reason, count in dropped.items()
        ]
        metric = {
            "name": "ragon.telemetry.dropped",
            "unit": "{record}",
            "sum": {
                "dataPoints": points,
                "aggregationTemporality": CUMULATIVE,
                "isMonotonic": True,
            },
        }
        resource = self._resource(self._attribute("ragon.producer", self.producer))
        scoped = {"scope": self._scope("ragon"), "metrics": [metric]}
        return self._frame({"resourceMetrics": [{"resource": resource, "scopeMetrics": [scoped]}]})

    @classmethod
    def _frame(cls, message: Mapping[str, Any]) -> bytes:
        payload = json.dumps(message, separators=(",", ":")).encode("ascii")
        return len(payload).to_bytes(4, "big") + payload

    def _send(self) -> None:
        while True:
            with self.changed:
                self.changed.wait_for(lambda: bool(self.queue))
                frame = self.queue.popleft()
                self.queued -= len(frame)
                self.sending = True
            sent = self._deliver(frame)
            with self.changed:
                self.sending = False
                if not sent:
                    self._drop(UNAVAILABLE)
                self.changed.notify_all()

    def _deliver(self, frame: bytes) -> bool:
        """Send the drop counts and a record; a connection the writer closed is replaced once."""
        for _ in range(2):
            try:
                if self.wire is None:
                    self._connect()
                if self.wire is None:
                    return False
                self._tell_drops(self.wire)
                self.wire.sendall(frame)
            except TimeoutError:
                self._disconnect()
                return False
            except OSError:
                self._disconnect()
            else:
                return True
        return False

    def _drop(self, reason: str) -> None:
        """Count one lost record; the caller holds the lock."""
        self.dropped[reason] += 1
        self.untold = True

    def _tell_drops(self, wire: socket.socket) -> None:
        """Tell this connection the totals, unless it knows them.

        Whether the last connection was read, or died with a report in its buffer, cannot be seen
        from here: each one is told everything, and the writer counts what is new (tracker #1577).
        """
        with self.changed:
            dropped = dict(self.dropped) if self.untold else {}
            self.untold = False
        if dropped:
            wire.sendall(self._report(dropped))

    def _connect(self) -> None:
        # A Windows Python has no Unix sockets; there every record is dropped as `unavailable`.
        if time.monotonic() < self.retry_at or not hasattr(socket, "AF_UNIX"):
            return
        self.retry_at = time.monotonic() + RETRY_S
        wire = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        wire.settimeout(STALLED_S)
        try:
            wire.connect(str(self.path))
        except OSError:
            wire.close()
            raise
        self.wire = wire
        with self.changed:
            self.untold = True

    def _disconnect(self) -> None:
        # Part of a record may be on the wire: only a new connection starts at a boundary.
        if self.wire is not None:
            self.wire.close()
            self.wire = None
