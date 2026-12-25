"""The connections of a primary's gate while the egress audit runs (FRONTDOOR R50).

The gate sends model requests to the cluster's nodes. It runs in a container of its own, so the
trace of a session does not show that. On a primary the audit therefore looks at the gate's own
sockets in `/proc` for as long as the session runs, and compares where they lead with the machines
that are paired with this primary. These connections stay allowed with the air gap on. Any other
connection to another machine is a failure.

A look is taken every `LOOK_S` seconds, so a connection that is shorter than that can be missed: a
pass says that none was seen, not that there was none, and `lines` prints that. Linux only, as the
audit is.
"""

import asyncio
import contextlib
import ipaddress
import json
import socket
import subprocess
import sys
import threading
from pathlib import Path
from types import TracebackType
from typing import Final, Self

from dreamference.audit.egress_verdict import FAIL, PASS, TRACE_FAILED, EgressVerdict
from dreamference.audit.strace_parser import StraceParser

GATE_LABEL: Final[str] = "ragon.model-gate=1"
LOOK_S: Final[float] = 0.02
DOCKER_S: Final[float] = 10.0
LISTENING: Final[str] = "0A"
TABLES: Final[tuple[str, ...]] = ("tcp", "tcp6", "udp", "udp6")
# The fields of a line in /proc/net/tcp.
LOCAL, REMOTE, STATE, INODE = 1, 2, 3, 9
WORD: Final[int] = 4
IPV6: Final[int] = 6
LITTLE_ENDIAN: Final[str] = "little"


class ClusterConnections:
    """Watches the gate from `with` to its end; `apply` then adds what was seen to the verdict."""

    def __init__(self) -> None:
        """Read which connections are declared."""
        self.declared: dict[str, str] = {}
        self.seen: set[str] = set()
        self.unproven = ""
        self._gates: list[int] = []
        self._done = threading.Event()
        self._thread = threading.Thread(target=self._watch, daemon=True)
        self.primary = self._is_primary()
        if self.primary:
            # Each on its own: a damaged file says nothing about the nodes in the other one.
            for places in (self._door_places, self._session_places):
                try:
                    self.declared |= places()
                except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
                    self._doubt(f"the list of the cluster's nodes cannot be read: {error}")

    @staticmethod
    def _is_primary() -> bool:
        from dreamference.node.node_certificate import NodeCertificate

        return NodeCertificate.is_primary()

    @classmethod
    def _door_places(cls) -> dict[str, str]:
        """Return `addr:port` of each paired machine in the gate's list of nodes, with its id.

        The model requests go there, and the questions for an advisor. A machine in the list that is
        not paired is not declared.

        Raises:
            ValueError: The list is damaged. A missing one is an empty list.
        """
        from dreamference.node.door_node_list import DoorNodeList
        from dreamference.node.node_pairing import NodePairing

        with contextlib.suppress(FileNotFoundError):
            json.loads(DoorNodeList.path().read_text(encoding="utf-8"))  # `rows` takes it as empty
        return {
            cls._target(address, row["port"]): name
            for name, row in [*DoorNodeList.rows().items(), *DoorNodeList.advisors().items()]
            if NodePairing.record_path(name).is_file()
            for address in cls._addresses(row["host"])
        }

    @classmethod
    def _session_places(cls) -> dict[str, str]:
        """Return `addr:port` of each paired node that `placement.json` names, with its id.

        The gate's own code reads the file and looks each node up, so what the gate would refuse,
        a file or an address, is not declared. A machine that is not paired is not looked up.

        Raises:
            ValueError: The gate cannot use the file. A missing one names no node.
        """
        from dreamference.node.node_pairing import NodePairing
        from dreamference.vllm_server import model_gate
        from dreamference.vllm_server.model_gate_placement import PLACEMENT_FILE, GatePlacement

        placement = GatePlacement(str(model_gate.GATE_DIR))
        config = placement.config()
        if placement.unusable:
            raise ValueError(f"the gate cannot use {PLACEMENT_FILE} and its settings")
        found = {}
        for name, peer in config.peers.items() if config else ():
            if not NodePairing.record_path(name).is_file():
                continue
            with contextlib.suppress(OSError):  # the gate does not reach it either
                for address in asyncio.run(peer.target.addresses()):
                    found[cls._target(address.partition("%")[0], peer.target.port)] = name
        return found

    @staticmethod
    def _addresses(host: str) -> set[str]:
        try:
            return {str(ipaddress.ip_address(host.partition("%")[0]))}
        except ValueError:
            pass
        try:
            return {str(found[4][0]).partition("%")[0] for found in socket.getaddrinfo(host, None)}
        except OSError:
            return set()

    @staticmethod
    def _target(address: str, port: int) -> str:
        read = ipaddress.ip_address(address)
        read = getattr(read, "ipv4_mapped", None) or read  # as `_address` shows it
        return f"[{read}]:{port}" if read.version == IPV6 else f"{read}:{port}"

    # -- looking at the gate -------------------------------------------------------------------

    def __enter__(self) -> Self:
        """Start to watch; on a machine that is no primary there is nothing to watch."""
        if self.primary:
            try:
                self._gates = self.gate_pids()
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                # Whether nodes are declared or not: a gate may run that nobody looks at.
                self._doubt(f"Docker does not say where the primary's gate runs: {error}")
            if self._gates:
                self._thread.start()
            elif self.declared:
                self._doubt("the primary's gate does not run")
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        """Stop to watch."""
        self._done.set()
        if self._gates:
            self._thread.join()

    @staticmethod
    def gate_pids() -> list[int]:
        """Return the process of each gate that runs on this machine, as Docker names it.

        Raises:
            OSError: Docker could not be started.
            ValueError: It gave no process number.
            SubprocessError: It failed or did not answer in time.
        """

        def docker(*arguments: str) -> list[str]:
            return subprocess.run(
                ["docker", *arguments],
                capture_output=True,
                text=True,
                timeout=DOCKER_S,
                check=True,
            ).stdout.split()

        gates = docker("ps", "-q", "--filter", f"label={GATE_LABEL}")
        pids = docker("inspect", "-f", "{{.State.Pid}}", *gates) if gates else []
        return [int(pid) for pid in pids if int(pid)]

    def _doubt(self, why: str) -> None:
        self.unproven = self.unproven or why

    def _watch(self) -> None:
        last = False
        while not last:
            last = self._done.wait(LOOK_S)  # one more look after the session's end
            for pid in self._gates:
                try:
                    self.seen |= self.look(Path("/proc", str(pid)))
                except (OSError, ValueError, IndexError) as error:
                    self._doubt(f"the connections of the primary's gate cannot be read: {error}")
                    return

    @classmethod
    def look(cls, process: Path) -> set[str]:
        """Return where the process is connected to on other machines, by its own doing.

        A connection to a port the process listens on was made by the other side: a client.

        Raises:
            OSError: The process is gone, or it belongs to someone else.
        """
        own = set()
        for entry in (process / "fd").iterdir():
            with contextlib.suppress(FileNotFoundError):  # closed since the folder was read
                own.add(str(entry.readlink()))
        rows = []
        for table in TABLES:
            path = process / "net" / table
            if not path.exists():  # a machine without IPv6
                continue
            for line in path.read_text(encoding="ascii").splitlines()[1:]:
                fields = line.split()
                if f"socket:[{fields[INODE]}]" in own:
                    rows.append((table, fields))
        served = {
            fields[LOCAL].rpartition(":")[2] for _, fields in rows if fields[STATE] == LISTENING
        }
        found = set()
        for table, fields in rows:
            address, _, port = fields[REMOTE].rpartition(":")
            answers = table.startswith("tcp") and fields[LOCAL].rpartition(":")[2] in served
            where = cls._address(address)
            if int(port, 16) and not answers and not cls.on_this_machine(where):
                found.add(cls._target(where, int(port, 16)))
        return found

    @staticmethod
    def _address(text: str) -> str:
        """Read an address as the kernel prints it: words of 32 bits in the machine's own order."""
        raw = bytes.fromhex(text)
        if sys.byteorder == LITTLE_ENDIAN:
            raw = b"".join(raw[at : at + WORD][::-1] for at in range(0, len(raw), WORD))
        address = ipaddress.ip_address(raw)
        return str(getattr(address, "ipv4_mapped", None) or address)

    @staticmethod
    def on_this_machine(address: str) -> bool:
        """Tell whether an address is this machine's loopback."""
        return StraceParser.is_loopback(address)

    # -- the result ----------------------------------------------------------------------------

    def apply(self, verdict: EgressVerdict) -> EgressVerdict:
        """Return the verdict with what the gate did.

        A connection that is not declared is a failure. What could not be watched is no pass.
        """
        problems = [
            f"the primary's gate connected to {target}: not a node of this cluster"
            for target in sorted(self.seen - set(self.declared))
        ]
        if problems:
            kept = verdict.problems if verdict.status == FAIL else []
            doubt = [self.unproven] if self.unproven else []
            return EgressVerdict(FAIL, [*kept, *doubt, *problems])
        if self.unproven and verdict.status == PASS:
            return EgressVerdict(TRACE_FAILED, [self.unproven])
        return verdict

    def lines(self) -> list[str]:
        """Return for the report what is declared and how sure the look at the gate is."""
        found = [
            f"Cluster connection: the primary's gate sends requests to node {name} at {target}"
            f" ({'seen' if target in self.seen else 'not seen'} during this audit); it stays"
            " allowed at `/airgapped on`."
            for target, name in sorted(self.declared.items())
        ]
        if self._gates:
            found.append(
                f"The primary's gate was looked at every {LOOK_S * 1000:.0f} ms while the session"
                " ran. A connection shorter than that can be missed, so this does not prove that"
                " there was no other one."
            )
        return found

    def record(self) -> dict[str, dict[str, list[str]]]:
        """Return the same for the JSON result; empty on a machine that is no primary."""
        if not self.primary:
            return {}
        return {
            "cluster_connections": {"declared": sorted(self.declared), "seen": sorted(self.seen)}
        }
