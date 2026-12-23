"""Revokes the advisor stage's copied pairing credentials when a node is unpaired."""

import subprocess
from collections.abc import Callable, Iterable, Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Final

from dreamference.advisor.link_binding import LINK_FILES, PEERS_NAME
from dreamference.advisor.local_stage import LocalStage
from dreamference.advisor.stage_stop_error import StageStopError
from dreamference.advisor.stage_unproven_error import StageUnprovenError
from dreamference.config.file_lock import FileLock

STATE_REL: Final[str] = ".local/share/dreamference/advisor"
KEY_FIELDS: Final[int] = 2


class LinkAuthorization:
    """Serializes stage startup and revocation around the pairing's copied pin.

    One rule for every removal: the stage that is really registered or running is compared with this
    profile's record. The removed pairing's own stage stops, another pairing's or another profile's
    is left, and where nothing tells which it is the pairing stays.
    """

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
    def owns_stage(root: Path, node: str, paired: Iterable[Mapping[str, Any]]) -> bool:
        """Whether removing the pairing with `node` ends the setup in `root`.

        Raises:
            StageUnprovenError: A stage is here and nothing tells whether it is that pairing's.
            OSError: The service manager did not answer.
        """
        mine = LocalStage(root).peer_is(node, paired)
        if mine is None:
            raise StageUnprovenError
        return mine

    @classmethod
    def owns_key_stage(
        cls, root: Path, tag: str, key_tag: Callable[[str], str], *, wipe: bool = False
    ) -> bool:
        """Whether removing the key with `tag` ends the setup in `root`.

        Args:
            root: The advisor directory.
            tag: The tag of the key that is being removed.
            key_tag: Gives a public key's tag.
            wipe: This profile's data goes too, so its stage stops whichever node is the peer.

        Raises:
            StageUnprovenError: Nothing tells whose stage it is: an older setup kept no key of its
                peer, and the registered command has only the peer's name.
            StageStopError: The service manager did not answer.
        """
        try:
            fields = (root / PEERS_NAME).read_text(encoding="utf-8").split()
        except FileNotFoundError:
            fields = []
        peer = key_tag(" ".join(fields[:KEY_FIELDS])) if len(fields) >= KEY_FIELDS else ""
        try:
            stage = LocalStage(root)
            here = stage.here()
        except OSError as error:
            raise StageStopError(f"Could not check the advisor stage: {error}") from error
        if here and not wipe and (not peer or stage.contradicts()):
            raise StageUnprovenError
        return peer == tag or (here and wipe)

    @staticmethod
    def revoke(root: Path) -> str:
        """Stops the stage, then clears its credentials and its record; the caller holds the lock.

        The Windows service manager stops, and deregisters, a stage that it runs.

        Returns:
            str: What to tell when the registered stage is another profile's: it keeps running, and
                only this profile's outdated record goes.

        Raises:
            StageStopError: The stage does not stop. Nothing was cleared, so that a retry finds the
                stage by the same peer and key.
        """
        try:
            stage = LocalStage(root)
            if stage.service is None:
                stage.engine.unload()
            elif not stage.elsewhere():
                stage.service.uninstall(stage.model)
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            raise StageStopError(f"Could not stop the advisor stage: {error}") from error
        for name in LINK_FILES:
            (root / name).unlink(missing_ok=True)
        state = stage.state
        state.forget_setup()
        state.peer, state.peer_node, state.link = "", "", ""
        state.write(root)
        if not stage.elsewhere():
            return ""
        return (
            f"The Advisor stage registered on this node ({stage.registered}) is another profile's "
            "and was left as it is."
        )
