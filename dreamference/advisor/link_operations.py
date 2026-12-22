"""What the advisor pair may ask a node over its paired key (the forced `node serve-job` command).

The pairing key runs the restricted dispatcher, never a shell, so the probe and the key request are
two narrow operations of their own: a bounded zero stream and this node's public pairing key.
"""

import sys
from pathlib import Path
from typing import Final

from dreamference.node.node_pairing import NodePairing

PROBE_OPERATION: Final[str] = "advisor-link-probe"
KEY_OPERATION: Final[str] = "advisor-link-key"
MAX_PROBE_BYTES: Final[int] = 64 * 1024 * 1024
CHUNK: Final[int] = 1024 * 1024


class AdvisorLinkOperations:
    """The two operations, with the stream and the key path injectable for tests."""

    @classmethod
    def handles(cls, operation: str) -> bool:
        """Whether `operation` is one of the advisor link operations."""
        return operation in (PROBE_OPERATION, KEY_OPERATION)

    @classmethod
    def run(cls, operation: str, arguments: list[str], out=None, key: Path | None = None) -> int:
        """Carries out one operation; refuses anything but its exact shape (exit 2)."""
        out = out or sys.stdout.buffer
        if operation == PROBE_OPERATION and len(arguments) == 1:
            if not arguments[0].isdigit() or not 0 < int(arguments[0]) <= MAX_PROBE_BYTES:
                return 2
            left = int(arguments[0])
            while left:
                step = min(left, CHUNK)
                out.write(bytes(step))
                left -= step
            out.flush()
            return 0
        if operation == KEY_OPERATION and not arguments:
            path = key or Path(str(NodePairing.key_path()) + ".pub")
            try:
                text = path.read_text(encoding="utf-8")
            except OSError:
                return 1
            out.write(text.encode("utf-8"))
            out.flush()
            return 0
        return 2
