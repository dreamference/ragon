"""The primary's look at its nodes: where they are, and whether they may take requests (R40 to R42).

`NodePoolCheck.run` is `ragon-admin node check`, which a user timer starts every minute
(`node_pool_timer.py`). It makes the list of the nodes from the pairings, so a cluster that was
paired before this release gets its list without a new pairing. For each node it:

- asks for the report at the listed address, and looks the node up on the network only when it gives
  none there. The node's certificate says who answers, so a wrong address is never taken for it;
- holds it out when its version or its model is not the right one;
- runs the self-test when it has not passed one with this version and build. A node that failed is
  tried again after `AGAIN_S`; a node that is held by a job is left alone.

A node that was just paired and serves nothing gets the primary's model first. A node that was
paired before, or that serves something, is never changed from here.
"""

import json
import sys
import time
from contextlib import suppress
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.config.ports import DEFAULT_MODEL_PORT
from dreamference.node import node_verdict
from dreamference.node.door_node_list import DoorNodeList, Row
from dreamference.node.group_endpoint.door_nodes import SERVED_FILE
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.node_failed_error import NodeFailedError
from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import INFO_OPERATION, NODE_ID, NodePairing
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.node.node_self_test import NodeSelfTest
from dreamference.node.node_verdict import NodeVerdict

# How long a node that failed its self-test rests before the next one, if nothing changed there.
AGAIN_S: Final[float] = 600.0
INFO_S: Final[float] = 30.0
# A node that is away must not hold up the look at the others; the next look comes in a minute.
LOOKUP_S: Final[float] = 0.0
LOOPBACK: Final[str] = "127.0.0.1"
OPEN: Final[str] = "open"

Place = tuple[str, int]


class NodePoolCheck:
    """One look at all nodes of this primary."""

    def __init__(self) -> None:
        """Read what this primary serves."""
        self._test = NodeSelfTest()
        self._own = self.own_model()

    @staticmethod
    def own_model() -> tuple[str, str]:
        """Return the version this primary serves, and the build; an empty one when it serves none."""
        from dreamference import __version__
        from dreamference.vllm_server.model_gate_service import ModelGateService

        path = DoorNodeList.path().with_name(SERVED_FILE)
        served = ModelGateService.read_json(str(path)) or {}
        return str(served.get("version") or __version__), str(served.get("build") or "")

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
            if NodeCertificate.is_primary() and NodePairing.paired():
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
            sys.stdout.write("\n".join(cls.lines()) + "\n")
        except (OSError, ValueError) as error:
            sys.stderr.write(f"❌ {error}\n")
            return 1
        return 0

    @staticmethod
    def lines() -> list[str]:
        """Return each paired node with its state and the reason."""
        rows, out = DoorNodeList.rows(), []
        for record in NodePairing.paired():
            row = rows.get(str(record["node"]))
            if row is None:
                state = "not found on the network yet"
            elif row["tested"]:
                speed = row.get("speed")
                state = "passed its self-test" + (f", {speed:.1f} tokens per second" * bool(speed))
            elif row.get("problem"):
                state = f"held out ({row['problem']}): {row.get('detail', '')}"
            else:
                state = f"not tested yet ({row.get('waiting') or 'next'}): {row.get('detail', '')}"
            out.append(f"{record.get('name') or record['node']}: {state}")
        return out or ["No node is paired."]

    def look(self) -> None:
        """Look at each paired node once and bring the list in line."""
        NodePairing.resolve_wait_s = LOOKUP_S  # this command is a process of its own
        DoorNodeList.keep()
        records = {str(record["node"]): record for record in NodePairing.paired()}
        rows = DoorNodeList.rows()
        reports = {
            node: self._test.report(node, row["host"], row["port"]) for node, row in rows.items()
        }
        silent = [node for node in records if reports.get(node) is None]
        for node, place in self._places(silent).items():
            for host, port in place:
                reports[node] = self._test.report(node, host, port)
                if reports[node] is not None:
                    break
            else:
                if node in rows or not place:
                    continue  # it may be off: what is listed stays
                host, port = place[0]
            DoorNodeList.place(node, host, port)
        rows = DoorNodeList.rows()
        for node, record in records.items():
            if node in rows:
                self._judge(record, rows[node], reports.get(node))

    def _places(self, nodes: list[str]) -> dict[str, list[Place]]:
        """Find where nodes may be now, with one look at the network for all of them."""
        if not nodes:
            return {}
        from dreamference.vllm_server.model_gate import ModelGate

        found = {}
        for node, sockets in NodePairing.model_probe_addresses(nodes).items():
            split = (each.rpartition(":") for each in sockets)
            found[node] = [
                (host.strip("[]"), ModelGate.link_port(int(port or DEFAULT_MODEL_PORT)))
                for host, _, port in split
            ]
        return found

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
        found = {"version": report.version, "build": report.build}
        same = all(row.get(name) == value for name, value in found.items())
        verdict = self._test.mismatch(report.version, report.build, self._own)
        if verdict.problem:
            if (row["tested"], row.get("problem"), same) != (False, verdict.problem, True):
                DoorNodeList.judged(node, verdict.problem, verdict.detail, speed=None, **found)
            return
        if same and row["tested"]:
            if row.get("waiting"):
                DoorNodeList.note(node, waiting="", detail="")
            return
        tried = row.get("tested_at", 0) if same and row.get("problem") else 0
        if 0 <= time.time() - tried < AGAIN_S:
            return
        verdict = self._try(record, row, report)
        if verdict.waiting:
            self._wait(node, row, verdict)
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
    def _wait(node: str, row: Row, verdict: NodeVerdict) -> None:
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
        from dreamference.night_shift.night_shift_host import NightShiftHost
        from dreamference.node.node_remote import NodeRemote

        node = str(record["node"])
        verdict = NodeSelfTest.not_now(None)
        info = self._info(record) if new else None
        if info is not None and info.get("version") != self._own[0]:
            verdict = self._test.mismatch(info.get("version"), None, self._own)
            DoorNodeList.judged(node, verdict.problem, verdict.detail)
            return
        if info is not None and info.get("runner"):
            verdict = NodeVerdict(waiting=node_verdict.HELD, detail=f"{info['runner']} holds it")
        elif info is not None:
            port = info.get("model_port") or DEFAULT_MODEL_PORT
            host = f"http://{NodeRemote.url_host(row['host'])}:{port}"
            key = NodeSelfTest.shipped(self._own[1])
            rested = not 0 <= time.time() - row.get("sent_at", 0) < AGAIN_S
            if NightShiftHost.served_model(host) is None and key and rested:
                verdict = NodeVerdict(
                    waiting=node_verdict.LOADING, detail=f"it gets {key} from this primary"
                )
                NodePoolTimer.send_model(node)
            elif not rested:
                return
        self._wait(node, row, verdict)

    def send_model(self, node_id: str) -> int:
        """Copy the primary's model to a node over the network and start it there (R40)."""
        from dreamference.node.node_adapter_sync import NodeAdapterSync
        from dreamference.node.node_model_sync import NodeModelSync
        from dreamference.node.node_remote import NodeRemote

        key = NodeSelfTest.shipped(self._own[1])
        if not NODE_ID.fullmatch(node_id) or not NodePairing.record_path(node_id).is_file():
            raise ValueError(f"{node_id} is not the id of a paired node")
        if key is None:
            raise ValueError("this primary serves no model that Ragon ships")
        code, lines = NodeAdapterSync.after(NodeModelSync.sync(node_id, key), node_id, key, None)
        sys.stdout.writelines(f"{line}\n" for line in lines)
        code = code or NodeRemote.set_model(node_id, key)
        DoorNodeList.note(node_id, sent_at=int(time.time()))
        if code:
            DoorNodeList.note(
                node_id,
                waiting=node_verdict.LOADING,
                detail=f"{key} could not be copied or started; it is tried again",
            )
        else:
            DoorNodeList.settled(node_id)
        return code

    def _own_speed(self) -> float | None:
        """Return the speed of the primary's own model, measured once for each version and build."""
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
        with suppress(OSError):
            key = (AdapterServing.gate_dir() / KEY_FILE).read_text(encoding="utf-8").strip()
        engine = ForwardNode(
            "primary", LOOPBACK, ModelGate.engine_port(port), None, local=True, engine_key=key
        )
        try:
            # The best of all tries: a slow first answer must not lower the floor.
            return NodeSelfTest().generation(engine, float("inf"), served[0])
        except (NodeFailedError, ValueError):
            return None
