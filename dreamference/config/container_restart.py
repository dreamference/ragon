"""Who starts a container of Ragon again: Docker, or the update record (tracker #1566).

Where update rollback is set up, Docker may start nothing by itself, because it does not know which version is
installed (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, §7). Then `ragon-containers.service` starts the
containers, at boot and after a crash, but none that was stopped.
"""

from __future__ import annotations

import contextlib
import os
import time
from pathlib import Path
from typing import Final

STATE: Final[Path] = Path("/var/lib/ragon-update")
RECORD: Final[str] = "record.json"
STOPPED: Final[str] = "containers.stopped"
POLICY: Final[str] = "unless-stopped"
LABEL: Final[str] = "ragon.restart"


class ContainerRestart:
    """Builds the restart arguments of a `docker run`, and writes down a stop that Docker did not see."""

    @classmethod
    def args(cls) -> list[str]:
        """Returns the restart arguments, to be placed between `run` and the image.

        Returns:
            list[str]: Docker's policy `unless-stopped`; with an update record the policy `no`, and
                `unless-stopped` as a label, which the containers' service and the undo of the set-up read.
        """
        if not (STATE / RECORD).exists():
            return ["--restart", POLICY]
        return ["--restart", "no", "--label", f"{LABEL}={POLICY}"]

    @classmethod
    def stops_are_written(cls) -> bool:
        """Returns whether this host keeps the list of stopped containers: update rollback is set up."""
        return (STATE / STOPPED).exists()

    @classmethod
    def write_stop(cls, name: str) -> None:
        """Keeps a container down whose processes were killed without Docker, until somebody starts it.

        Only where update rollback is set up: its file exists only there. A failure is not reported.

        Args:
            name: The container's name.
        """
        line = f"{name} {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}\n"
        with contextlib.suppress(OSError):
            file = os.open(STATE / STOPPED, os.O_WRONLY | os.O_APPEND)
            try:
                os.write(file, line.encode())
            finally:
                os.close(file)
