"""The advisor's local state file: what setup did, so that remove and text-only undo exactly that."""

import json
import os
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

from dreamference.advisor.system import valid_peer, valid_target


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
    url: str = ""
    ca_file: str = ""
    previous_target: str | None = None

    @staticmethod
    def _path(root: Path) -> Path:
        return root / "state.json"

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
        # Values are untrusted too: a bad one is dropped, never passed on to a host command.
        target = known.get("previous_target")
        if target is not None and not valid_target(target):
            known["previous_target"] = None
        peer = known.get("peer")
        if peer and not valid_peer(peer):
            known["peer"] = ""
        if not isinstance(known.get("installed", False), bool):
            known["installed"] = False
        if known.get("half") not in (None, 0, 1) or isinstance(known.get("half"), bool):
            known["half"] = None
        if not isinstance(known.get("link", ""), str):
            known["link"] = ""
        return cls(**known)

    def write(self, root: Path) -> None:
        """Writes the file atomically."""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = root / f".state.{os.getpid()}.tmp"
        tmp.write_text(json.dumps(asdict(self)), encoding="utf-8")
        tmp.replace(self._path(root))
