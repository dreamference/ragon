"""The advisor's local state file: what setup did, so that remove and text-only undo exactly that."""

import json
import os
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any

from dreamference.advisor.state_error import AdvisorStateError


_TYPES: dict[str, tuple[type, ...]] = {
    "installed": (bool,),
    "half": (int, type(None)),
    "peer": (str,),
    "link": (str,),
    "previous_target": (str, type(None)),
}


@dataclass
class AdvisorState:
    """What is recorded on this box. `previous_target` is set only when setup changed it."""

    installed: bool = False
    half: int | None = None
    peer: str = ""
    link: str = ""
    previous_target: str | None = None

    @staticmethod
    def _path(root: Path) -> Path:
        return root / "state.json"

    @classmethod
    def read(cls, root: Path) -> "AdvisorState":
        """Reads the file; a missing one gives the empty state.

        Raises:
            AdvisorStateError: When the file is not a JSON object with fields of the right types.
        """
        path = cls._path(root)
        try:
            data: Any = json.loads(path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return cls()
        except (OSError, ValueError) as error:
            raise AdvisorStateError(f"the state file {path} is damaged ({error}); delete it") from error
        if not isinstance(data, dict):
            raise AdvisorStateError(f"the state file {path} is damaged (not an object); delete it")
        for key, allowed in _TYPES.items():
            value = data.get(key)
            if key in data and (not isinstance(value, allowed) or (
                isinstance(value, bool) and bool not in allowed
            )):
                raise AdvisorStateError(f"the state file {path} is damaged ({key}); delete it")
        known = {k: v for k, v in data.items() if k in cls.__dataclass_fields__}
        return cls(**known)

    def write(self, root: Path) -> None:
        """Writes the file atomically."""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = root / f".state.{os.getpid()}.tmp"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(json.dumps(asdict(self)))
        tmp.replace(self._path(root))
