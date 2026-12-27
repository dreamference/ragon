"""The stage that is registered or runs on this box, and whether this profile's setup made it."""

from pathlib import Path
from typing import Final

from dreamference.advisor.link_binding import LINK_FILES, PEERS_NAME
from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.advisor.registered_stage import RegisteredStage
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ModelStore
from dreamference.advisor.windows_service_manager import SETUP_ID, WindowsServiceManager

KEY_FIELDS: Final[int] = 2


class OwnStage:
    """One reading of the box and of the record in `root`; ownership is proved, never inferred.

    A Windows box has one stage service for all its profiles. Setup gives each registration an id of
    its own and records it, so only an equal id proves that this profile's setup made the service.
    Elsewhere the proof is the pid file, with the start time of the process that this setup started.
    """

    def __init__(self, root: Path, service: WindowsServiceManager | None = None) -> None:
        """Reads both sides.

        Raises:
            OSError: The service manager did not answer.
        """
        self.root = root
        self.model = ModelStore(root).dir.resolve()
        self.state = AdvisorState.read(root)
        self.engine = ProcessAdvisorEngine(root, lambda: None)
        self.service = service
        if service is None and WindowsServiceManager.here():
            self.service = WindowsServiceManager()
        self.registered = (
            self.service.configuration() if self.service and self.service.exists() else None
        )
        self.here = (
            self.registered is not None if self.service else self.engine.running() is not None
        )

    def ours(self) -> bool:
        """Whether the stage here is proved to be of this profile's setup."""
        if self.service is None:
            return self.here
        return self.registered is not None and self._ids() == {self.state.setup_id}

    def anothers(self) -> bool:
        """Whether the stage here is proved to be of another setup: both have an id, and they differ."""
        return self.registered is not None and len(self._ids()) > 1

    def whole(self) -> bool:
        """Whether a setup is here that a removal of its pairing ends.

        A registered Windows stage; elsewhere the process or, as after a restart of the box, the
        recorded half.
        """
        return self.here or (self.service is None and self.state.half is not None)

    def left_over(self) -> bool:
        """Whether only parts of a setup are here, as an end or a setup that was cut off leaves them."""
        return not self.whole() and (
            self.state.half is not None or any((self.root / name).exists() for name in LINK_FILES)
        )

    def _ids(self) -> set[str]:
        """The registered and the recorded id; empty unless both are valid."""
        ids = {(self.registered.setup_id if self.registered else "") or "", self.state.setup_id}
        return ids if all(SETUP_ID.fullmatch(each) for each in ids) else set()

    def recorded(self) -> RegisteredStage:
        """The registration that this profile's setup made, as its record has it."""
        return RegisteredStage(self.state.setup_id, self.model, Path(self.state.program))

    @staticmethod
    def peer_keys(root: Path) -> set[str]:
        """The public keys of the nodes that the setup in `root` was made with, as far as it kept them."""
        try:
            kept = [(root / PEERS_NAME).read_text(encoding="utf-8")]
        except FileNotFoundError:
            kept = []
        kept += [each["key"] for each in AdvisorState.read(root).machines]
        fields = [line.split()[:KEY_FIELDS] for line in kept]
        return {" ".join(each) for each in fields if len(each) == KEY_FIELDS}

    def stop(self) -> bool:
        """Stops this profile's stage and keeps its setup; whether it ran.

        Raises:
            RuntimeError: The process does not stop.
            OSError: The service does not stop.
        """
        if self.service is None:
            self.engine.unload()
            return self.here
        ran = self.service.running_start() != ""
        self.service.stop()
        return ran
