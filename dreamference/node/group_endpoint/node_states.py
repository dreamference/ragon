"""The primary checks its nodes and keeps their states (specs/DREAMFERENCE_FRONTDOOR.md §2.6, R46).

Each node is asked for its report every 3 s, counted from start to start, with a limit of 2 s
(OP41). So a node that falls silent right after a good check is Down 8 s later. A request that
found no node there takes it out at once and starts a check. So do two requests in a row that it
answered with a server error, which its report does not show.

`NodeStates` is the only one that puts nodes into the pool of the placement policy and takes them
out. Everything runs in one event loop; only the checks wait.
"""

import asyncio
import contextlib
import logging
import ssl
import sys
import time
from collections.abc import Callable, Mapping, Sequence
from typing import Any, Final

from dreamference.node.cluster_tls import (
    EXPIRED,
    MISSING,
    CertificateStatus,
    ClusterTls,
    ClusterTlsError,
)
from dreamference.node.group_endpoint import node_failed_error
from dreamference.node.group_endpoint.node_reader import NodeReader
from dreamference.node.group_endpoint.node_report import READY as SERVING
from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.group_endpoint.node_report_error import (
    NOT_A_REPORT,
    REFUSED,
    TURNED_AWAY,
    UNREACHABLE,
    NodeReportError,
)
from dreamference.node.group_endpoint.node_state import READY, UNPAIRED, NodeState
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.group_endpoint.pool_state import error_row
from dreamference.node.group_endpoint.watched_node import WatchedNode

LOG: Final[logging.Logger] = logging.getLogger(__name__)

EVERY_S: Final[float] = 3.0
LIMIT_S: Final[float] = 2.0
# SGLang and vLLM do not say how many requests they run at once. A node is never overfilled.
SEATS_UNKNOWN: Final[int] = 1

# The failures of a request that mean that nobody is there. After one error status
# (`node_failed_error.NODE_ERROR`) the node is only checked: it did answer, and one request that
# every engine fails at must not take one node after the other out for everybody.
GONE: Final[frozenset[str]] = frozenset(
    {node_failed_error.UNREACHABLE, node_failed_error.LOST, node_failed_error.STALLED}
)

# OpenSSL's X509_V_ERR_CERT_HAS_EXPIRED and X509_V_ERR_CERT_REVOKED.
VERIFY_REASONS: Final[Mapping[int, str]] = {10: "node-expired", 23: "node-revoked"}
CERTIFICATE_REFUSED: Final[str] = "refused"
OWN: Final[str] = "primary-"
# The role of a certificate that this machine shows as a node, not as the primary.
NODE_ROLE: Final[str] = "node"
# The node runs another version or build than the one it passed its self-test with.
CHANGED: Final[str] = "changed"


class NodeStates:
    """The nodes of the cluster without the primary's own model."""

    def __init__(
        self,
        placement: Placement,
        reader: NodeReader,
        settings: Callable[[], dict[str, Any] | None],
        on_step: Callable[[PlacementStep], None],
        *,
        certificates: Callable[[], Sequence[CertificateStatus]] = ClusterTls.status,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        """Create it without nodes.

        Args:
            placement: The policy whose pool follows the states.
            reader: The check.
            settings: Admin's settings (`GatePlacement.node_settings`); None when unusable.
            on_step: Gets each step of the policy that a change of a node led to.
            certificates: How long the primary's own certificates last.
            clock: Seconds source that never goes back.
        """
        self._placement = placement
        self._reader = reader
        self._settings = settings
        self._on_step = on_step
        self._certificates = certificates
        self._clock = clock
        self._nodes: dict[str, WatchedNode] = {}
        # Unknown until the settings could be read once: then every node counts as drained.
        self._drained: frozenset[str] | None = None
        self._caps: dict[str, int] = {}

    def add(
        self,
        node_id: str,
        host: str,
        port: int,
        *,
        tested: bool,
        error: tuple[str, float] | None = None,
    ) -> None:
        """Watch a paired node, or note its new address. Needs a running event loop.

        Args:
            node_id: The node.
            host: Its address.
            port: Its link port.
            tested: It passed its self-test before; else it is Testing until `tested`. Of no
                effect on a node that is watched already.
            error: Its last failure, when an earlier gate knew one.
        """
        node = self._nodes.get(node_id)
        if node is not None:
            node.host, node.port = host, port
            return
        node = WatchedNode(node_id, host, port, NodeState(tested=tested), self._clock())
        node.error = error
        self._nodes[node_id] = node
        node.task = asyncio.create_task(self._watch(node))

    def remove(self, node_id: str) -> None:
        """Forget a node that left the cluster; what still runs there fails now."""
        node = self._nodes.pop(node_id, None)
        if node is None:
            return
        self._stop(node)
        self._reader.forget(node_id)
        self._on_step(self._placement.node_removed(node_id))
        node.lost.set()

    def close(self) -> None:
        """Stop all checks."""
        for node in self._nodes.values():
            self._stop(node)

    def tested(
        self, node_id: str, problem: str = "", passed: tuple[str, str] | None = None
    ) -> None:
        """A node's self-test passed, or it is held out for a problem (R41, R42).

        Args:
            node_id: The node.
            problem: Why it is held out; empty when it passed.
            passed: The version and the build it passed with. While its reports name others, it is
                held out.
        """
        node = self._nodes.get(node_id)
        if node is not None:
            word = node.state.word
            node.state.tested(problem)
            node.passed, node.changed = passed, False
            self._compare(node)
            self._apply(node, word)

    @staticmethod
    def _compare(node: WatchedNode) -> None:
        """Hold a node out while it is not what was tested, and only then."""
        if node.passed is None or node.report is None:
            return
        changed = (node.report.version, node.report.build) != node.passed
        if changed != node.changed:
            node.changed = changed
            node.state.tested(CHANGED if changed else "")

    def request_failed(self, node_id: str, kind: str) -> None:
        """A forwarded request failed on a node.

        Args:
            node_id: The node.
            kind: `NodeFailedError.kind`.
        """
        node = self._nodes.get(node_id)
        if node is None:
            return
        word = node.state.word
        node.error = (kind, time.time())
        # Only the first failure starts a check. Requests that were sent before it fail a little
        # later, and a check for each would make three good ones in no time.
        if node.state.answers:
            node.wake.set()
        if kind in GONE:
            node.state.request_failed(kind)
        elif kind == node_failed_error.NODE_ERROR:
            node.state.request_error(kind)
        elif kind == node_failed_error.REFUSED:
            node.state.request_refused(CERTIFICATE_REFUSED)
        self._apply(node, word)

    def request_answered(self, node_id: str) -> None:
        """A node gave a good answer, so its next server error is the first one again.

        Call it for each request whose `ForwardResult.outcome` is `FINISHED` with a `status` below
        400, with the result's `node_id`. An answer that was cut, or whose client left, says nothing.
        """
        node = self._nodes.get(node_id)
        if node is not None:
            node.state.request_answered()

    def follow_settings(self) -> None:
        """Take over the drains and the lowered caps (R55) Admin saved.

        Each check does it. Call it before a request is placed too, and a change counts at once.
        While the settings cannot be read, the last ones stay.
        """
        found = self._settings()
        if found is not None:
            nodes = found["nodes"]
            self._drained = frozenset(name for name in nodes if nodes[name].get("drain"))
            self._caps = {name: row["cap"] for name, row in nodes.items() if row.get("cap")}
        out = {name: self._drained is None or name in self._drained for name in self._nodes}
        # The nodes that come back first: a request that waits must not find the pool empty only
        # because one save drained a node and gave another one free.
        for node_id in sorted(self._nodes, key=out.__getitem__):
            node = self._nodes[node_id]
            word = node.state.word
            node.state.drain(out[node_id])
            self._apply(node, word)

    def word(self, node_id: str) -> str:
        """Return the state of a node, `UNPAIRED` for one that is not of this cluster."""
        node = self._nodes.get(node_id)
        return UNPAIRED if node is None else node.state.word

    def node(self, node_id: str) -> WatchedNode | None:
        """Return what is known of a node; read only."""
        return self._nodes.get(node_id)

    def nodes(self) -> tuple[WatchedNode, ...]:
        """Return all nodes; read only."""
        return tuple(self._nodes.values())

    def rows(self) -> dict[str, dict[str, Any]]:
        """Return what `PoolState` writes of each node, without the sessions."""
        return {
            name: {
                "state": node.state.word,
                "reason": node.state.reason,
                "version": None if node.report is None else node.report.version,
                "seats": None if node.report is None else node.report.cap,
                "error": error_row(node.error),
            }
            for name, node in self._nodes.items()
        }

    @staticmethod
    def _stop(node: WatchedNode) -> None:
        if node.task is not None:
            node.task.cancel()

    async def _watch(self, node: WatchedNode) -> None:
        while True:
            due = self._clock() + EVERY_S
            node.wake.clear()
            try:
                self.follow_settings()
                await self._check(node)
            except Exception:  # a caller's `on_step` failed: the node must still be watched
                LOG.exception("the states could not follow node %s", node.node_id)
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(node.wake.wait(), max(0.0, due - self._clock()))

    async def _check(self, node: WatchedNode) -> None:
        report, why, cause = None, UNREACHABLE, None
        try:
            async with asyncio.timeout(LIMIT_S):
                report, step = await self._reader.read(node.node_id, node.host, node.port)
            self._on_step(step)
        except NodeReportError as error:
            why, cause = error.reason, error.__cause__
        except ClusterTlsError:
            why = REFUSED
        except TimeoutError:
            pass
        except Exception:  # a check that ends for good would leave the node in the pool
            LOG.exception("the check of node %s failed", node.node_id)
        word = node.state.word
        if report is not None:
            self._answered(node, report)
        else:
            self._silent(node, why, cause)
        self._apply(node, word)

    def _answered(self, node: WatchedNode, report: NodeReport) -> None:
        if self._room(report) is None:
            node.state.missed(NOT_A_REPORT, self._clock())
            return
        node.report = report
        self._compare(node)
        hold = str(report.hold.get("kind")) if report.hold else ""
        if report.state == SERVING:
            node.state.good(hold)
        else:
            node.state.missed(report.state, self._clock(), hold)

    def _silent(self, node: WatchedNode, why: str, cause: BaseException | None) -> None:
        # The node may just close on a primary whose certificate ended, so silence is looked at too.
        own = self._own_certificate() if why != NOT_A_REPORT else ""
        if own:
            node.state.refused(own)
        elif why == REFUSED:
            code = cause.verify_code if isinstance(cause, ssl.SSLCertVerificationError) else 0
            node.state.refused(VERIFY_REASONS.get(code, CERTIFICATE_REFUSED))
        elif why == TURNED_AWAY:
            node.state.turned_away(CERTIFICATE_REFUSED, UNREACHABLE, self._clock())
        else:
            node.state.missed(why, self._clock(), silent=why == UNREACHABLE)

    def _own_certificate(self) -> str:
        """What is wrong with the primary's own certificates, or an empty string."""
        try:
            rows = self._certificates()
        except ImportError:  # no `cryptography` here: the dates cannot be read
            return ""
        for row in rows:
            if row["role"] != NODE_ROLE and row["state"] in (EXPIRED, MISSING):
                return OWN + row["state"]
        return ""

    @staticmethod
    def _room(report: NodeReport) -> tuple[int, int] | None:
        """The seats and the longest request; None when the node sent something else."""
        seats = SEATS_UNKNOWN if report.cap is None else report.cap
        longest = sys.maxsize if report.max_length is None else report.max_length
        usable = type(seats) is int and seats >= 0 and type(longest) is int
        usable = usable and (report.hold is None or isinstance(report.hold, dict))
        return (seats, longest) if usable else None

    def _apply(self, node: WatchedNode, before: str) -> None:
        """Bring the pool, `lost`, `hung` and the log in line with a node's state."""
        word = node.state.word
        if word != before:
            node.since = self._clock()
            LOG.info("node %s: %s -> %s %s", node.node_id, before, word, node.state.reason)
        failure = node.state.failure
        if failure and (word != before or node.error is None or node.error[0] != failure):
            node.error = (failure, time.time())
        room = self._room(node.report) if word == READY and node.report is not None else None
        if room is not None:
            room = (min(room[0], self._caps.get(node.node_id, room[0])), room[1])
        if node.state.answers and node.lost.is_set():
            node.lost = asyncio.Event()
        if room != node.room:
            node.room = room
            if room is None:
                step = self._placement.node_out(node.node_id)
            else:
                step = self._placement.node_ready(node.node_id, seats=room[0], max_length=room[1])
            self._on_step(step)
        if node.state.dead:
            node.lost.set()
        if node.state.hung(self._clock()):
            node.hung.set()
        else:
            node.hung.clear()
