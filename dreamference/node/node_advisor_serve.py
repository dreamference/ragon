"""The four fixed requests of the Advisor pair to a paired node: a probe stream, its key, its status, its record."""

import sys
from pathlib import Path
from typing import TYPE_CHECKING, Final

from dreamference.node.node_pairing import KEY_NAME

if TYPE_CHECKING:
    from dreamference.advisor.process_engine import ProcessAdvisorEngine

PROBE_OPERATION: Final[str] = "advisor-probe"
KEY_OPERATION: Final[str] = "advisor-key"
STATUS_OPERATION: Final[str] = "advisor-status"
RECORD_OPERATION: Final[str] = "advisor-record"
NOT_READY: Final[str] = "not ready"
MAX_PROBE_BYTES: Final[int] = 64 * 1024 * 1024
CHUNK: Final[int] = 1 << 20
KEY_TYPE: Final[str] = "ssh-ed25519"
MIN_FIELDS: Final[int] = 2
REFUSED: Final[int] = 2


class NodeAdvisorServe:
    """Answers `advisor-probe <bytes>`, `advisor-key`, `advisor-status` and `advisor-record`."""

    @classmethod
    def serve(cls, operation: str, arguments: list[str], key_tag: str | None = None) -> int | None:
        """Runs one of the four requests; None when the shape is not one of them."""
        if operation == PROBE_OPERATION and len(arguments) == 1 and arguments[0].isdecimal():
            return cls.probe(int(arguments[0]))
        if operation == KEY_OPERATION and not arguments:
            return cls.public_key()
        if operation == STATUS_OPERATION and not arguments:
            return cls.status(key_tag)
        if operation == RECORD_OPERATION and not arguments:
            return cls.record(key_tag)
        return None

    @staticmethod
    def _engine(key_tag: str | None) -> "ProcessAdvisorEngine | None":
        """This box's engine, for the box it is paired with only."""
        from dreamference.advisor.link_authorization import STATE_REL
        from dreamference.advisor.link_binding import PEERS_NAME
        from dreamference.advisor.process_engine import ProcessAdvisorEngine
        from dreamference.node.node_serve import NodeServe

        root = Path.home() / STATE_REL
        try:
            asker_is_peer = NodeServe.key_tag((root / PEERS_NAME).read_text("utf-8")) == key_tag
        except (OSError, IndexError):
            asker_is_peer = False
        return ProcessAdvisorEngine(root, lambda: None) if asker_is_peer else None

    @classmethod
    def status(cls, key_tag: str | None) -> int:
        """Prints `ready` when half 0 runs here and the asking box's half completes it.

        Half 1 never asks back, so two boxes set up as the same half cannot ask each other forever.
        """
        from dreamference.advisor.state import AdvisorState

        engine = cls._engine(key_tag)
        ready = (
            engine is not None
            and AdvisorState.read(engine.root).installed
            and AdvisorState.read(engine.root).half == 0
            and engine.healthy()
        )
        sys.stdout.write("ready\n" if ready else f"{NOT_READY}\n")
        return 0

    @classmethod
    def record(cls, key_tag: str | None) -> int:
        """Prints what this box's half runs, from this box alone: it asks nobody."""
        engine = cls._engine(key_tag)
        found = engine.record() if engine else None
        sys.stdout.write(f"{found.to_json() if found else NOT_READY}\n")
        return 0

    @staticmethod
    def probe(size: int) -> int:
        """Writes `size` zero bytes to standard output; more than the cap is refused."""
        if not 0 < size <= MAX_PROBE_BYTES:
            sys.stderr.write("the probe size is out of range\n")
            return REFUSED
        out, left, block = sys.stdout.buffer, size, bytes(CHUNK)
        while left:
            take = min(left, CHUNK)
            out.write(block[:take])
            left -= take
        out.flush()
        return 0

    @staticmethod
    def public_key() -> int:
        """Prints this box's pairing public key (`ssh-ed25519 AAAA...`), one line."""
        path = Path("~/.ssh").expanduser() / f"{KEY_NAME}.pub"
        try:
            fields = path.read_text(encoding="utf-8").split()
        except OSError:
            fields = []
        if len(fields) < MIN_FIELDS or fields[0] != KEY_TYPE:
            sys.stderr.write("this box has no ed25519 pairing key\n")
            return 1
        sys.stdout.write(f"{fields[0]} {fields[1]}\n")
        return 0
