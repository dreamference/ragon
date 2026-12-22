"""The advisor's local state file: what setup did, so that remove and text-only undo exactly that."""

import json
import os
import re
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

TARGET_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.@:\\-]{0,120}\.target")
STATE_NAME = "state.json"
PEER_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:@-]{0,127}")


def valid_target(value: object) -> bool:
    """True for a systemd target unit name: no leading dash (so never an option), `.target` suffix."""
    return isinstance(value, str) and TARGET_RE.fullmatch(value) is not None


@dataclass
class AdvisorState:
    """What is recorded on this box. `previous_target` is set only when setup changed it.

    `url` and `ca_file` are the engine's address and pinned CA; the launcher exports them as
    RAGON_ADVISOR_URL and RAGON_ADVISOR_CA only while `installed` is true.
    """

    installed: bool = False
    half: int | None = None
    peer: str = ""
    link: str = ""
    previous_target: str | None = None
    peer_node: str = ""
    url: str = ""
    ca_file: str = ""

    @staticmethod
    def _path(root: Path) -> Path:
        return root / STATE_NAME

    @classmethod
    def read(cls, root: Path) -> "AdvisorState":
        """Reads the file; a missing or damaged one gives the empty state."""
        try:
            data: dict[str, Any] = json.loads(cls._path(root).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return cls()
        if not isinstance(data, dict):
            return cls()
        known = {k: v for k, v in data.items() if k in cls.__dataclass_fields__}
        if not cls._typed(known):
            return cls()
        # The file is user-writable; a value that reaches a privileged command is checked here.
        if known.get("previous_target") is not None and not valid_target(known["previous_target"]):
            known["previous_target"] = None
        peer = known.get("peer", "")
        if peer != "" and not (isinstance(peer, str) and PEER_RE.fullmatch(peer)):
            known["peer"] = ""
        try:
            return cls(**known)
        except TypeError:
            return cls()

    @staticmethod
    def _typed(known: dict[str, Any]) -> bool:
        """Whether every recorded field has the type the state declares (a bool is no half)."""
        half = known.get("half")
        target = known.get("previous_target")
        return (
            isinstance(known.get("installed", False), bool)
            and (half is None or (isinstance(half, int) and not isinstance(half, bool)))
            and isinstance(known.get("peer", ""), str)
            and isinstance(known.get("link", ""), str)
            and isinstance(known.get("peer_node", ""), str)
            and isinstance(known.get("url", ""), str)
            and isinstance(known.get("ca_file", ""), str)
            and (target is None or isinstance(target, str))
        )

    def write(self, root: Path) -> None:
        """Writes the file atomically."""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = root / f".state.{os.getpid()}.tmp"
        tmp.unlink(missing_ok=True)
        fd = os.open(
            tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600
        )
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(json.dumps(asdict(self)))
        tmp.replace(self._path(root))
