"""Revokes the advisor stage's copied pairing credentials when a node is unpaired."""

import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

from dreamference.advisor.link_binding import LINK_FILES
from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.advisor.stage_stop_error import StageStopError
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ModelStore
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.config.file_lock import FileLock

STATE_REL: Final[str] = ".local/share/dreamference/advisor"


class LinkAuthorization:
    """Serializes stage startup and revocation around the pairing's copied pin."""

    @staticmethod
    @contextmanager
    def lock(root: Path) -> Iterator[None]:
        """Locks changes to the stage and its link credentials in this directory."""
        root.mkdir(parents=True, exist_ok=True, mode=0o700)
        with (root / "link.lock").open("a+b") as handle:
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @staticmethod
    def revoke(root: Path) -> None:
        """Stops the stage, then clears its credentials and its record; the caller holds the lock.

        The Windows service manager stops, and deregisters, a stage that it runs.

        Raises:
            StageStopError: The stage does not stop. Nothing was cleared, so that a retry finds the
                stage by the same peer and key.
        """
        state = AdvisorState.read(root)
        try:
            if state.service:
                WindowsServiceManager().uninstall(ModelStore(root).dir.resolve())
            else:
                ProcessAdvisorEngine(root, lambda: None).unload()
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            raise StageStopError(f"Could not stop the advisor stage: {error}") from error
        for name in LINK_FILES:
            (root / name).unlink(missing_ok=True)
        state.forget_setup()
        state.peer, state.peer_node, state.link = "", "", ""
        state.write(root)
