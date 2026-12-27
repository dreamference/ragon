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
import time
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

PAIRED_ACCOUNT: Final = "RagonJob"  # install.ps1 `$NodeJobAccount`
OFFER_NAME: Final = "offer.json"
STATE_NAME: Final = "state.json"
STAGE_NAME: Final = "stage.json"
STATE_KEPT_MS: Final = 10_000  # `STATE_KEPT` in advisor_answers.rs
READ_AGAIN_S: Final = 0.05  # as `fresh` there
STARTING: Final = "starting"  # as the engine says it, and as long as it has said nothing
STOPPED: Final = "stopped"
UNKNOWN: Final = "unknown"
# Half 0 answers once it is connected. Half 1 serves once it listens; from then on it says only whether
# half 0 is connected (`record` in advisor_answers.rs).
SERVES: Final = {0: ("up",), 1: ("listening", "up", "down")}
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
            peer = self._text(self._read(path) or {}, "peer")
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
        return bool(key) and self._text(self._read(path) or {}, "key") == key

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

    def health(self, state: AdvisorState, start: str) -> tuple[str, str]:
        """What the running service last said of its stage, and why.

        The file outlives the service and the setup that wrote it, so only what names this start of the
        service and the half that is installed here counts, and only while the service renews it. A
        service that runs is never called stopped for want of that.

        Args:
            state: This box's setup.
            start: Which start of the service runs, from `running_start`.
        """
        hidden = start.endswith(" -")  # the system did not say when it began
        path = self._manager.machine_path() / PAIR_FOLDER / STATE_NAME
        said = None if hidden else self._read(path)
        if said is None and not hidden:
            # The service writes over the file, so one reading may meet it half written.
            time.sleep(READ_AGAIN_S)
            said = self._read(path)
        if said is None:
            # Hidden: no report is known to be this start's.
            return UNKNOWN, (
                "this account may not see when the service began"
                if hidden
                else "what it says of itself could not be read"
            )
        if said.get("start") != start:
            return STARTING, ""
        if type(said.get("state")) is not str or type(said.get("why")) is not str:
            return UNKNOWN, "what it says of itself is not whole"
        own = {
            "half": state.half or 0,
            "build": state.build,
            "manifest": state.manifest,
            "split": state.split,
        }
        # `true` equals 1 in Python, so the types are compared too.
        if any(
            type(said.get(name)) is not type(value) or said[name] != value
            for name, value in own.items()
        ):
            return UNKNOWN, "it runs another half, program, model or split than setup recorded"
        # Read after the file: the service may write between the two, and time only goes on.
        at, now = said.get("at"), self._manager.since_boot()
        if type(at) is not int or not 0 <= now - at <= STATE_KEPT_MS:
            return UNKNOWN, f"it has said nothing for {STATE_KEPT_MS // 1000} seconds"
        return self._text(said, "state"), self._text(said, "why")

    @staticmethod
    def _read(path: Path) -> dict[str, object] | None:
        """The object in the file, empty as long as nobody wrote one; None when it cannot be read."""
        try:
            value = json.loads(path.read_text("utf-8") or "{}")
        except (OSError, ValueError):
            return None
        return value if isinstance(value, dict) else None

    @staticmethod
    def _text(said: dict[str, object], name: str) -> str:
        value = said.get(name)
        return value if isinstance(value, str) else ""
