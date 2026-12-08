"""What `launchctl print` says about the SearXNG LaunchDaemon (SIDECARS SC6)."""

import re
from dataclasses import dataclass
from typing import Final

RUNNING: Final[str] = "running"


@dataclass(frozen=True)
class DaemonState:
    """What `launchctl print system/<label>` says."""

    loaded: bool
    running: bool = False
    pid: int | None = None
    last_exit: int | None = None

    @classmethod
    def parse(cls, text: str) -> "DaemonState":
        """Reads `state`, `pid` and `last exit code` out of `launchctl print` output."""
        state = re.search(r"^\s*state = (\S+)", text, re.M)
        pid = re.search(r"^\s*pid = (\d+)", text, re.M)
        exit_code = re.search(r"^\s*last exit code = (-?\d+)", text, re.M)
        return cls(
            loaded=True,
            running=bool(state and state.group(1) == RUNNING),
            pid=int(pid.group(1)) if pid else None,
            last_exit=int(exit_code.group(1)) if exit_code else None,
        )
