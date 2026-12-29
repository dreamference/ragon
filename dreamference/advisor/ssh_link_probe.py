"""The real link probe: round trip and throughput over the pair's own encrypted ssh link."""

import socket
import subprocess
import time
from collections.abc import Callable
from typing import Final

from dreamference.advisor.link_reading import LinkReading
from dreamference.advisor.native_node import NativeNode
from dreamference.advisor.pair import REQUEST, AdvisorPair
from dreamference.advisor.pair_refused_error import PairRefusedError
from dreamference.advisor.ssh_exit_error import SshExitError
from dreamference.advisor.ssh_reply import SshReply
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_refusal import NodeRefusal

PROBE_BYTES: Final[int] = 64 * 1024 * 1024
ROUNDS: Final[int] = 3
TIMEOUT_S: Final[int] = 120
SSH_PORT: Final[int] = 22
PROBE_REQUEST: Final[str] = "advisor-probe"  # the node dispatcher's bounded stream


class SshLinkProbe:
    """Measures the TCP round trip to the ssh port and a zero stream over the pair ssh."""

    def __init__(
        self,
        pair: AdvisorPair | None = None,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        """Args: pair: The trusted link builder. clock: a monotonic clock.

        The build's own link builder looks the peer up without storing the name it has now: the
        answer to the measurement may be a refusal, which changes nothing on this box.
        """
        self.pair = pair or AdvisorPair(lambda record: NodePairing.resolve(record, store=False))
        self._clock = clock

    def _argv(self, peer: str) -> list[str]:
        argv = self.pair.link_argv(peer)
        if argv[-1] != REQUEST:
            raise RuntimeError("unexpected link command")
        return argv

    def _connect_s(self, address: str) -> float:
        started = self._clock()
        with socket.create_connection((address, SSH_PORT), timeout=5):
            return self._clock() - started

    def _stream(self, argv: list[str], command: str) -> tuple[float, int]:
        started = self._clock()
        size, _ = SshReply.read([*argv[:-1], command], limit=PROBE_BYTES, timeout=TIMEOUT_S)
        if size != PROBE_BYTES:
            raise RuntimeError(f"expected {PROBE_BYTES} probe bytes, received {size}")
        return self._clock() - started, size

    def measure(self, peer: str) -> LinkReading:
        """Measures the link to `peer`. Setup asks this first, before it writes anything.

        Raises:
            PairRefusedError: The peer is not trusted, or a box of the pair runs a node program that
                does not answer the Advisor's requests.
            RuntimeError: The measurement failed.
        """
        if NativeNode.here():  # before the peer is looked for: it may be away
            raise PairRefusedError(NativeNode.refusal("This box"))
        argv = self._argv(peer)
        address = argv[-2].rsplit("@", 1)[-1]
        try:
            rtt = min(self._connect_s(address) for _ in range(ROUNDS))
            elapsed, size = self._stream(argv, f"{PROBE_REQUEST} {PROBE_BYTES}")
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            if isinstance(error, SshExitError) and NodeRefusal.answered(error.code, error.stderr):
                raise PairRefusedError(NativeNode.refusal(peer)) from error
            raise RuntimeError(f"the link to {peer} could not be measured: {error}") from error
        mbit_s = size * 8 / 1e6 / max(elapsed, 1e-6)
        return LinkReading(rtt_ms=rtt * 1000, mbit_s=mbit_s)
