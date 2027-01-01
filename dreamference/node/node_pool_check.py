"""The primary's look at its nodes: where they are, and whether they may take requests (R40 to R42).

`NodePoolCheck.run` is `ragon-admin node check`, which a user timer starts every minute
(`node_pool_timer.py`). It makes the list of the nodes from the pairings, without the nodes that an
older release paired and nobody has taken in yet (`old_way_nodes.py`): those it only asks whether
their pairing names this primary, for Admin's page. For each other node it:

- asks for the report at the listed address, and looks the node up on the network only when it gives
  none there. The node's certificate says who answers, so a wrong address is never taken for it;
- holds it out when its version or its model is not the right one;
- runs the self-test when it has not passed one with this version and build. A node that failed is
  tried again after `AGAIN_S`; a node that is held by a job is left alone.

Each node is looked at in a thread of its own and for `NODE_S` at most, so one that hangs holds up
no other.

A node that runs the advisor is asked for nothing else: it and the machine with the other half go to
the list's `advisors` and out of the nodes (R34), before any of the steps above.

A node that was just paired and is free gets the primary's model first; the node says itself
whether it is (`node_first_model.py`). A node that was paired before, or that has a server or a
model of its own, is never changed from here. A primary whose last node is gone removes the timer.
"""

import asyncio
import json
import sys
import threading
import time
from collections.abc import Callable
from contextlib import suppress
from functools import partial
from typing import Any, Final, TypeVar

from dreamference.advisor.http_constants import LINK_PORT
from dreamference.config.file_lock import FileLock
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node import node_verdict
from dreamference.node.cluster_tls import ClusterTlsError
from dreamference.node.door_node_list import DoorNodeList, Row
from dreamference.node.group_endpoint.advisor_pool import AdvisorPool
from dreamference.node.group_endpoint.door_nodes import GATE_VERSION_FILE, SERVED_FILE
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.node_failed_error import NodeFailedError
from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.key_accounts import SENT, TAKEN_BACK, KeyAccounts
from dreamference.node.node_certificate import NODE_TIMEOUT_S, NodeCertificate
from dreamference.node.node_first_model import ADVISOR_HALF, IN_USE, LEFT_ALONE
from dreamference.node.node_pairing import INFO_OPERATION, NODE_ID, NodePairing
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_self_test import GENERATION_S, REPORT_S, NodeSelfTest
from dreamference.node.node_serve import FIRST_MODEL_OPERATION
from dreamference.node.node_verdict import NodeVerdict
from dreamference.node.old_way_nodes import WAITS, OldWayNodes
from dreamference.node.removed_nodes import PAIRING_S, RemovedNodes

# How long a node that failed its self-test rests before the next one, if nothing changed there.
AGAIN_S: Final[float] = 600.0
INFO_S: Final[float] = 30.0
# The primary's own engine is measured while the nodes wait for the result.
OWN_S: Final[float] = 30.0
# The whole look at one node: more than its steps together may take, each of which has its own limit.
NODE_S: Final[float] = 2 * INFO_S + OWN_S + GENERATION_S + 6 * REPORT_S
# A node that is away must not hold up the look at the others; the next look comes in a minute.
LOOKUP_S: Final[float] = 0.0
# Nor may one whose name no name server answers for.
PLACES_S: Final[float] = 15.0
# Removed nodes are asked at the end of a look, so one that hangs must not delay the next look.
REMOVED_S: Final[float] = NODE_TIMEOUT_S + 5.0
LOOPBACK: Final[str] = "127.0.0.1"
OPEN: Final[str] = "open"

T = TypeVar("T")

Place = tuple[str, int]


class NodePoolCheck:
    """One look at all nodes of this primary."""

    def __init__(self) -> None:
        """Read what this primary serves."""
        self._test = NodeSelfTest()
        self._own = self.own_model()
        self._measuring = threading.Lock()
        self._speed: list[float | None] = []  # this look's one reading of the primary
        self._late: set[str] = set()

    @staticmethod
    def own_model() -> tuple[str, str]:
        """Return the version this primary serves, and the build; an empty one when it serves none."""
        from dreamference import __version__
        from dreamference.vllm_server.model_gate_service import ModelGateService

        path = DoorNodeList.path().with_name(SERVED_FILE)
        served = ModelGateService.read_json(str(path)) or {}
        gate = ModelGateService.read_json(str(path.with_name(GATE_VERSION_FILE))) or {}
        version = gate.get("version")
        if not isinstance(version, str) or not version:
            version = served.get("version")
        if not isinstance(version, str) or not version:
            version = __version__
        return version, str(served.get("build") or "")

    @classmethod
    def expect(cls, node_id: str) -> None:
        """Mark a node as new right before its pairing is saved, so a cut-off one is finished.

        The timer starts here for the same reason; without a paired node it removes itself again.

        `paired` marks it again and says so when it cannot.
        """
        with suppress(OSError, ValueError):
            if NodeCertificate.is_primary():
                DoorNodeList.welcome(node_id)
                NodePoolTimer.install()

    @classmethod
    def paired(cls, node_id: str) -> None:
        """Take in a node that was just paired. It is tested in the background, never in here."""
        if not NodeCertificate.is_primary():
            return
        try:
            DoorNodeList.welcome(node_id)
            started = NodePoolTimer.look_now()
        except (OSError, ValueError) as error:
            sys.stderr.write(f"⚠️  The list of the nodes could not be written: {error}\n")
            return
        if not started:
            sys.stderr.write(
                "⚠️  The nodes are not looked at by themselves; run: ragon-admin node check\n"
            )

    @classmethod
    def follow_nodes(cls) -> None:
        """Start the timer on a primary that has nodes; called when the model server starts."""
        with suppress(OSError, ValueError):
            if NodeCertificate.is_primary() and (NodePairing.paired() or RemovedNodes.waiting()):
                NodePoolTimer.look_now()

    @classmethod
    def run(cls, *, send_model: str | None = None) -> int:
        """Carry out `ragon-admin node check`.

        Args:
            send_model: Give this node the primary's model instead, and start it there.

        Returns:
            int: 0, or 1 when it could not be done.
        """
        if not NodeCertificate.is_primary():
            # The timer of a primary that became a node, or a call on the wrong machine.
            NodePoolTimer.remove()
            sys.stdout.write("Only a primary has nodes to look at.\n")
            return 1
        try:
            if send_model is not None:
                return cls().send_model(send_model)
            path = DoorNodeList.path()
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.with_name(".frontdoor-check.lock").open("a+b") as lock:
                try:
                    FileLock.lock(lock, wait=False)
                except BlockingIOError:
                    sys.stdout.write("The nodes are being looked at already.\n")
                    return 0
                cls().look()
                cls.tell_removed()
            cls._end_without_nodes()
            sys.stdout.write("\n".join(cls.lines()) + "\n")
        except (OSError, ValueError) as error:
            sys.stderr.write(f"❌ {error}\n")
            return 1
        return 0

    @classmethod
    def tell_removed(cls) -> None:
        """Go on with each removal: the steps on this side, then the nodes that have to confirm."""
        removals = RemovedNodes.waiting()
        RemovedNodes.spread(removals)
        cls.each(
            {
                str(each["node"]): partial(RemovedNodes.tell, each, wait=False)
                for each in removals
                if RemovedNodes.unfinished_there(each)
            },
            REMOVED_S,
        )

    @staticmethod
    def _end_without_nodes() -> None:
        """Remove the timer when the last node is gone; the next pairing starts it again.

        Not while a node is being paired: it is marked as new, and saved a moment later. Nor while
        a removed node still holds the cluster's secrets: this timer asks for them.
        """
        if DoorNodeList.pairing_now(PAIRING_S):
            return
        if NodePairing.paired() or RemovedNodes.waiting() or not NodePoolTimer.remove():
            return
        if DoorNodeList.pairing_now(PAIRING_S) or NodePairing.paired():  # in the order of a pairing
            NodePoolTimer.install()  # a pairing began or ended in between

    @staticmethod
    def lines() -> list[str]:
        """Return each paired node with its state and the reason."""
        rows, out = DoorNodeList.rows(), []
        advisors = DoorNodeList.advisors()
        peers = DoorNodeList.advisor_peers()
        for record in NodePairing.on_record():
            row = rows.get(str(record["node"]))
            own = KeyAccounts.own_state(record)
            if own == TAKEN_BACK:  # before SENT: a record may say both
                state = f"gave the key back: finish with ragon-admin node remove {record['name']}"
            elif own == SENT:
                state = "its pairing is not confirmed: pair it again, or remove it"
            elif OldWayNodes.waits(record):
                state = WAITS.format(name=record["name"])
            elif record["node"] in advisors or (
                # Named by the other half, and no coder node by its own answer.
                record["node"] in peers and (row is None or row.get("silent"))
            ):
                state = "runs the advisor, and gets no other request"
            elif row is None:
                state = "not found on the network yet"
            elif row["tested"]:
                speed = row.get("speed")
                state = "passed its self-test"
                if speed:
                    state += f", {speed:.1f} tokens per second"
            elif row.get("problem"):
                state = f"held out ({row['problem']}): {row.get('detail', '')}"
            else:
                state = f"not tested yet ({row.get('waiting') or 'next'}): {row.get('detail', '')}"
            out.append(f"{record.get('name') or record['node']}: {state}")
        return [*(out or ["No node is paired."]), *RemovedNodes.lines()]

    def look(self) -> None:
        """Look at each paired node once and bring the list in line."""
        NodePairing.resolve_wait_s = LOOKUP_S  # this command is a process of its own
        DoorNodeList.keep()
        paired = NodePairing.paired()
        old = {str(record["node"]): record for record in paired if OldWayNodes.waits(record)}
        records = {
            str(record["node"]): record for record in paired if str(record["node"]) not in old
        }
        rows = DoorNodeList.rows()
        reports: dict[str, NodeReport | None] = self.each(
            {
                node: partial(self._test.report, node, row["host"], row["port"])
                for node, row in rows.items()
                if node in records
            },
            2 * REPORT_S,
        )
        silent = [node for node in records if reports.get(node) is None]
        places = self.each({node: partial(self._places, node) for node in silent}, PLACES_S)
        advisors = self._advisors(records, rows, places)
        self.each(
            {
                node: partial(self._look_at, record, reports.get(node), places.get(node, []))
                for node, record in records.items()
                if node not in advisors
            },
            NODE_S,
            self._overdue,
        )
        # Last, so that one of them that hangs delays no node of the cluster.
        self.each(
            {node: partial(OldWayNodes.look, record, INFO_S) for node, record in old.items()},
            INFO_S,
        )

    def _advisors(
        self, records: dict[str, Any], rows: dict[str, Row], places: dict[str, list[Place]]
    ) -> set[str]:
        """Bring the list of the advisor machines in line and return them.

        One that gives no answer stays listed, since it may be off. Only a machine that refuses the
        connection runs no advisor any more.

        Args:
            records: The pairings to look at.
            rows: The nodes' rows.
            places: Where the silent nodes may be.
        """
        listed = DoorNodeList.advisors()
        known = {node: [row["host"]] for node, row in (rows | listed).items()}
        hosts = {
            node: [*known.get(node, []), *(host for host, _ in places.get(node, []))]
            for node in records
        }
        self.each(
            {node: partial(self._advisor_at, node, dict.fromkeys(hosts[node])) for node in records},
            PLACES_S,
        )
        return set(DoorNodeList.advisors())

    @staticmethod
    def _advisor_at(node: str, hosts: dict[str, None]) -> None:
        """Look for the advisor of one node at the addresses that are known for it."""
        refused = False
        for host in hosts:
            try:
                said = asyncio.run(AdvisorPool.look(None, node, host, LINK_PORT))
            except NodeFailedError as error:
                refused = refused or isinstance(error.__cause__, ConnectionRefusedError)
            except (ClusterTlsError, ValueError):
                continue
            else:
                others = [str(name) for name in said.get("peers") or [] if isinstance(name, str)]
                DoorNodeList.advisor(node, (host, LINK_PORT), str(said.get("peer") or ""), others)
                return
        if refused and node in DoorNodeList.advisors():
            DoorNodeList.no_advisor(node)

    @staticmethod
    def each(
        work: dict[str, Callable[[], T]],
        limit: float,
        overdue: Callable[[str], None] = lambda _: None,
    ) -> dict[str, T]:
        """Do the work for all nodes at once and return what ended in time.

        Args:
            work: What to do for each node.
            limit: Seconds for all of it.
            overdue: Called for each node whose work did not end; it is left behind.

        Raises:
            OSError: The list could not be written; the work for the other nodes is done.
            ValueError: As before.
        """
        done: dict[str, T] = {}
        failed: list[Exception] = []

        def do(node: str) -> None:
            try:
                done[node] = work[node]()
            except Exception as error:  # noqa: BLE001 - told below, when the other nodes are done
                failed.append(error)

        threads = {node: threading.Thread(target=do, args=(node,), daemon=True) for node in work}
        for thread in threads.values():
            thread.start()
        until = time.monotonic() + limit
        for node, thread in threads.items():
            thread.join(max(0.0, until - time.monotonic()))
            if thread.is_alive():
                overdue(node)
        if failed:
            raise failed[0]
        return dict(done)

    def _overdue(self, node: str) -> None:
        """Note a node whose look did not end. What it finds later is not written any more."""
        self._late.add(node)
        row = DoorNodeList.rows().get(node)
        if row is not None:
            late = f"the look at it took more than {NODE_S:.0f} s"
            self._note(node, row, NodeVerdict(waiting=node_verdict.UNREACHABLE, detail=late))

    def _look_at(
        self, record: dict[str, Any], report: NodeReport | None, places: list[Place]
    ) -> None:
        """Find one node if it is silent, and judge it.

        Args:
            record: Its pairing.
            report: What it said at the listed address.
            places: Where else it may be.
        """
        node = str(record["node"])
        for host, port in places:
            report = self._test.report(node, host, port)
            if report is not None:
                DoorNodeList.place(node, host, port)
                break
        else:
            if report is None and self._other_half(record):
                return
            if places and node not in DoorNodeList.rows():  # else it may be off: its row stays
                DoorNodeList.place(node, *places[0])
        DoorNodeList.note(node, silent=report is None)
        row = DoorNodeList.rows().get(node)
        if row is not None:
            self._judge(record, row, report)

    def _other_half(self, record: dict[str, Any]) -> bool:
        """Tell whether a silent node is to be left alone as the other half of an advisor.

        The name that the first half gives may be wrong or old, so the node is asked itself: only its
        own word takes its row away, and one that says it is free gets a row and its first model.
        """
        node = str(record["node"])
        if node not in DoorNodeList.advisor_peers():
            return False
        used = self._in_use(record)
        if used == ADVISOR_HALF:
            DoorNodeList.unlist(node)
        return bool(used) and node not in DoorNodeList.rows()

    @staticmethod
    def _places(node: str) -> list[Place]:
        """Find where a node may be now. By itself: a name server may not answer for its name."""
        from dreamference.vllm_server.model_gate import ModelGate

        sockets = NodePairing.model_probe_addresses([node]).get(node, ())
        split = (each.rpartition(":") for each in sockets)
        return [
            (host.strip("[]"), ModelGate.link_port(int(port or DEFAULT_MODEL_PORT)))
            for host, _, port in split
        ]

    def _judge(self, record: dict[str, Any], row: Row, report: NodeReport | None) -> None:
        """Test one node if it is due, and write what came out."""
        node = str(record["node"])
        new = node in DoorNodeList.read()["new"]
        if report is None:
            if not row["tested"]:
                self._silent(record, row, new=new)
            return
        if new:
            DoorNodeList.settled(node)
        found = {"version": report.version, "build": report.build, "primary": self._own[1]}
        same = all(row.get(name) == value for name, value in found.items())
        verdict = self._test.mismatch(report.version, report.build, self._own)
        if verdict.problem and same and row.get("problem") == verdict.problem:
            return  # as it is listed
        if verdict == NodeVerdict():
            if same and row["tested"]:
                if row.get("waiting"):
                    DoorNodeList.note(node, waiting="", detail="")
                return
            tried = row.get("tested_at", 0) if same and row.get("problem") else 0
            if 0 <= time.time() - tried < AGAIN_S:
                return
            verdict = self._try(record, row, report)
        self._write(node, row, verdict, found)

    def _write(self, node: str, row: Row, verdict: NodeVerdict, found: dict[str, Any]) -> None:
        """Write what came out, unless the look at the node was given up before."""
        if node in self._late:
            return
        if verdict.waiting:
            self._note(node, row, verdict)
        else:
            DoorNodeList.judged(node, verdict.problem, verdict.detail, speed=verdict.speed, **found)

    def _try(self, record: dict[str, Any], row: Row, report: NodeReport) -> NodeVerdict:
        """Run the self-test on a node, unless something holds it."""
        verdict = self._test.not_now(report)
        if verdict.waiting:
            return verdict
        node = ForwardNode(str(record["node"]), row["host"], row["port"], None)
        return self._held(record) or self._test.test(node, report, self._own_speed())

    @staticmethod
    def _note(node: str, row: Row, verdict: NodeVerdict) -> None:
        """Note why a node could not be tested. The reason of a failed test stays beside it."""
        fields = {"waiting": verdict.waiting}
        if not row.get("problem"):
            fields["detail"] = verdict.detail
        DoorNodeList.note(node, **fields)

    def _info(self, record: dict[str, Any]) -> dict[str, Any] | None:
        answer = NodePairing.run(record, INFO_OPERATION, timeout=INFO_S)
        with suppress(ValueError, TypeError):
            info = json.loads(answer.stdout) if answer.returncode == 0 else None
            if isinstance(info, dict) and info.get("node") == record["node"]:
                return info
        return None

    def _held(self, record: dict[str, Any]) -> NodeVerdict | None:
        """Ask the node what holds its runner's lock, which its gate cannot see.

        Without an answer it is not tested: a job may hold the GPU.
        """
        info = self._info(record)
        if info is None:
            return NodeVerdict(
                waiting=node_verdict.UNREACHABLE, detail="it does not answer over the pairing's SSH"
            )
        if info.get("runner"):
            return NodeVerdict(waiting=node_verdict.HELD, detail=f"{info['runner']} holds it")
        return None

    def _silent(self, record: dict[str, Any], row: Row, *, new: bool) -> None:
        """A node that never passed gives no report: give a new one the model, or say why."""
        node = str(record["node"])
        verdict = NodeSelfTest.not_now(None)
        info = self._info(record) if new else None
        if info is not None and info.get("version") != self._own[0]:
            verdict = self._test.mismatch(info.get("version"), None, self._own)
            self._write(node, row, verdict, {})
            return
        if info is not None and info.get("runner"):
            verdict = NodeVerdict(waiting=node_verdict.HELD, detail=f"{info['runner']} holds it")
        elif info is not None:
            key = NodeSelfTest.shipped(self._own[1])
            if 0 <= time.time() - row.get("sent_at", 0) < AGAIN_S:
                return
            if key:
                used = self._in_use(record)
                detail = f"it gets no model from here: {used}" if used else f"it gets {key}"
                verdict = NodeVerdict(waiting=node_verdict.LOADING, detail=detail)
                if not used and node not in self._late:
                    NodePoolTimer.send_model(node)
        self._write(node, row, verdict, {})

    @staticmethod
    def _in_use(record: dict[str, Any]) -> str:
        """Ask a node what uses it; empty only when it says that nothing does.

        A models endpoint that does not answer says nothing: a server may be loading, or slow.
        """
        answer = NodePairing.run(record, FIRST_MODEL_OPERATION, timeout=INFO_S)
        with suppress(ValueError, TypeError, KeyError):
            if answer.returncode == 0:
                return str(json.loads(answer.stdout)[IN_USE])
        return "it does not say whether something is served there"

    def send_model(self, node_id: str) -> int:
        """Copy the primary's model to a free node over the network and start it there (R40).

        The node looks at itself again right before the start, since the copy takes minutes. One
        that is in use by then is left as it is, which is no failure.
        """
        from dreamference.node.node_adapter_sync import NodeAdapterSync
        from dreamference.node.node_model_sync import NodeModelSync

        key = NodeSelfTest.shipped(self._own[1])
        if not NODE_ID.fullmatch(node_id) or not NodePairing.record_path(node_id).is_file():
            raise ValueError(f"{node_id} is not the id of a paired node")
        if key is None:
            raise ValueError("this primary serves no model that Ragon ships")
        record = NodePairing.find(node_id)
        if record is None:
            raise ValueError(f"{node_id} is not the id of a paired node")
        if used := self._in_use(record):
            return self._left(node_id, used)
        code, lines = NodeAdapterSync.after(
            NodeModelSync.sync(node_id, key), node_id, key, None, keep=True
        )
        sys.stdout.writelines(f"{line}\n" for line in lines)
        if code == 0:
            request = f"{FIRST_MODEL_OPERATION} {key}"
            code = NodePairing.run(record, request, capture=False).returncode
        DoorNodeList.note(node_id, sent_at=int(time.time()))
        if code == LEFT_ALONE:
            return self._left(node_id, "it is in use by now")
        if code:
            DoorNodeList.note(
                node_id,
                waiting=node_verdict.LOADING,
                detail=f"{key} could not be copied or started; it is tried again",
            )
        else:
            DoorNodeList.settled(node_id)
        return code

    @staticmethod
    def _left(node_id: str, why: str) -> int:
        detail = f"it gets no model from here: {why}"
        sys.stdout.write(f"{node_id}: {detail}\n")
        DoorNodeList.note(node_id, waiting=node_verdict.LOADING, detail=detail)
        return 0

    def _own_speed(self) -> float | None:
        """Return the speed of the primary's own model; one reading serves all nodes of a look."""
        with self._measuring:
            if not self._speed:
                self._speed.append(self._read_own_speed())
            return self._speed[0]

    def _read_own_speed(self) -> float | None:
        """Return the speed that is kept for this version and build, or measure it."""
        kept = DoorNodeList.read()["primary"]
        if (kept.get("version"), kept.get("build")) == self._own:
            return float(kept["speed"])
        speed = self._measure_own()
        if speed is not None:
            DoorNodeList.primary_speed(speed, *self._own)
        return speed

    @staticmethod
    def _measure_own() -> float | None:
        """Measure the own engine; None while it does not serve, is in use, or a job holds it."""
        from dreamference.night_shift.night_shift_host import NightShiftHost
        from dreamference.night_shift.night_shift_queue import NightShiftQueue
        from dreamference.node.node_advertiser import NodeAdvertiser
        from dreamference.vllm_server.adapter_serving import KEY_FILE, AdapterServing
        from dreamference.vllm_server.model_gate import ModelGate

        port = NodeAdvertiser.model_port()
        host = f"http://{LOOPBACK}:{port}"
        served = NightShiftHost.served_model(host)
        load = NightShiftHost.metrics(host)
        if served is None or load is None or load["running"]:
            return None
        if ModelGate.state()["state"] != OPEN or NightShiftQueue.runner_holder():
            return None
        key = ""
        with suppress(OSError, ValueError):
            key = (AdapterServing.gate_dir() / KEY_FILE).read_text(encoding="utf-8").strip()
        engine = ForwardNode(
            "primary", LOOPBACK, ModelGate.engine_port(port), None, local=True, engine_key=key
        )
        try:
            # The best of all tries: a slow first answer must not lower the floor.
            return NodeSelfTest().generation(engine, float("inf"), served[0], OWN_S)
        except (NodeFailedError, TimeoutError, ValueError):
            return None
