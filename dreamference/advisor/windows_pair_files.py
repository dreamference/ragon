"""The files of the Advisor pair that the whole Windows box shares, outside every profile.

On a native Windows node the paired login is an account of its own, and so is the stage's service.
Neither can read the profile of the person who ran the setup. What they need lies in the box's
Advisor folder, where only administrators create anything, one folder for each reader:

    pair    what the other node may ask for: the paired login reads it and writes nowhere, and the
            service changes one file in it, how its stage is
    link    the pair's key and what the service starts: the service reads it, the paired login does not
    run     the engine's log, which the service writes and nothing reads back

Who may open a folder is set before anything is written in it. The service's account exists only while
the service is registered, and Windows refuses a right for it before: only `offer` comes earlier.
"""

import json
from pathlib import Path
from typing import Final

from dreamference.advisor.link_binding import KEY_NAME, PEERS_NAME
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.windows_access_list import CHANGES, READS
from dreamference.advisor.windows_service_manager import (
    LINK_FOLDER,
    PAIR_FOLDER,
    RUN_FOLDER,
    WindowsServiceManager,
)
from dreamference.advisor.windows_stage_report import WindowsStageReport

PAIRED_ACCOUNT: Final = "RagonJob"  # install.ps1 `$NodeJobAccount`
OFFER_NAME: Final = "offer.json"
STATE_NAME: Final = "state.json"
STAGE_NAME: Final = "stage.json"
SERVES: Final = {0: "up", 1: "listening"}
NEEDS_NODE: Final = (
    f"The Advisor pair needs the native Ragon node of this box and its account {PAIRED_ACCOUNT}: "
    "install that first, and run this as an administrator."
)


class WindowsPairFiles:
    """Writes what advisor_answers.rs and advisor_stage.rs in `ragon-rs/supervisor/src` read."""

    def __init__(self, manager: WindowsServiceManager) -> None:
        """Args: manager: Makes the folders and sets who may read them."""
        self._manager = manager

    def offer(self, key: str, peer: str | None = None) -> None:
        """Lets the paired nodes ask this box for its half; without an offer it refuses them all.

        Args:
            key: This box's public pairing key.
            peer: The tag of the other half's key, which alone is told how the stage is. None keeps
                the one of an earlier setup, so that a setup that is run again takes nothing away.

        Raises:
            OSError: The folder is not this box's own, or could not be written.
        """
        try:
            folder = self._manager.folder(PAIR_FOLDER, self._manager.sid_of(PAIRED_ACCOUNT), READS)
        except OSError as error:
            raise OSError(f"{error} {NEEDS_NODE}") from error
        path = folder / OFFER_NAME
        if peer is None:
            peer = self._field(path, "peer")
        staging = path.with_suffix(".tmp")
        staging.write_text(json.dumps({"key": key, "peer": peer}), encoding="utf-8")
        staging.replace(path)

    def health_file(self) -> None:
        """Makes the one file of the offer that the service changes, for it may make none there.

        Raises:
            OSError: There is no offer, the service is not registered, or its right could not be set.
        """
        path = self._manager.machine_path() / PAIR_FOLDER / STATE_NAME
        path.touch()
        self._manager.grant(path)

    def offers(self, key: str) -> bool:
        """Whether the box offers its half with this pairing key already."""
        path = self._manager.machine_path() / PAIR_FOLDER / OFFER_NAME
        return bool(key) and self._field(path, "key") == key

    def stage(self, state: AdvisorState, key: bytes, peer_key: str) -> None:
        """Hands the service, which is registered by now, the pair's key and what it starts.

        Raises:
            OSError: A folder is not this box's own, or could not be written.
        """
        sid = self._manager.sid()
        folder = self._manager.folder(LINK_FOLDER, sid, READS)
        self._manager.folder(RUN_FOLDER, sid, CHANGES)
        for name, content in self._handed(state, key, peer_key).items():
            (folder / name).write_bytes(content)

    def has_stage(self, state: AdvisorState, key: bytes, peer_key: str) -> bool:
        """Whether `stage` would write what is there already, which is what a running stage read."""
        folder = self._manager.machine_path() / LINK_FOLDER
        try:
            return all(
                (folder / name).read_bytes() == content
                for name, content in self._handed(state, key, peer_key).items()
            )
        except OSError:
            return False

    @staticmethod
    def _handed(state: AdvisorState, key: bytes, peer_key: str) -> dict[str, bytes]:
        """Every file that the service reads when it starts, by name."""
        started = {
            "engine": state.program,
            "build": state.build,
            "manifest": state.manifest,
            "split": state.split,
            "node": state.peer_node,
        }
        return {
            KEY_NAME: key,
            PEERS_NAME: f"{peer_key}\n".encode(),
            STAGE_NAME: json.dumps(started).encode(),
        }

    def report(self) -> WindowsStageReport | None:
        """What the service says of its stage now; None when that is nothing whole and current."""
        path = self._manager.machine_path() / PAIR_FOLDER / STATE_NAME
        report = WindowsStageReport.read(path)
        return report if report and report.current() else None

    def health(self, instance: str) -> tuple[str, str]:
        """The state that `instance`, which runs now, gives and its reason, of one report; "" for none."""
        report = self.report()
        own = report is not None and report.instance == instance
        return (report.state, report.why) if report and own else ("", "")

    def forget_health(self) -> None:
        """Empties what the service last said, while it does not run; it stays the service's file.

        Raises:
            OSError: The file could not be written.
        """
        path = self._manager.machine_path() / PAIR_FOLDER / STATE_NAME
        if path.exists():
            path.write_text("", encoding="utf-8")

    @staticmethod
    def _field(path: Path, name: str) -> str:
        try:
            value = json.loads(path.read_text("utf-8"))[name]
        except (OSError, ValueError, KeyError, TypeError):
            return ""
        return value if isinstance(value, str) else ""
