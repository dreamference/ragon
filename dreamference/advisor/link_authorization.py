"""Revokes the advisor stage's copied pairing credentials when a node is unpaired."""

from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

from dreamference.advisor.link_binding import LINK_FILES
from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.advisor.state import AdvisorState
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
        """Stops the stage and clears its credentials while the caller holds the lock.

        Raises:
            RuntimeError: The stage does not stop. Its credentials are cleared all the same; the peer
                stays recorded, so that another unpairing stops the stage.
        """
        stopped = False
        try:
            ProcessAdvisorEngine(root, lambda: None).unload()
            stopped = True
        finally:
            for name in LINK_FILES:
                (root / name).unlink(missing_ok=True)
            state = AdvisorState.read(root)
            state.forget_setup()
            if stopped:
                state.peer, state.peer_node, state.link = "", "", ""
            state.write(root)
