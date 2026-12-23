"""The stage that is really set up on this box, compared with what this profile recorded."""

from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any

from dreamference.advisor.process_engine import ProcessAdvisorEngine
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ModelStore
from dreamference.advisor.windows_service_manager import WindowsServiceManager


class LocalStage:
    """One reading of the box and of the record, so that both sides of a comparison belong together.

    A Windows box has one stage service for all its profiles: only the command it is registered with
    tells whose it is, and each profile keeps its model in its own folder. Elsewhere the engine's
    process is found through the profile's own pid file, so it is always this profile's.
    """

    def __init__(self, root: Path, service: WindowsServiceManager | None = None) -> None:
        """Reads the record in `root` and, where there is a service manager, the registration."""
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

    def elsewhere(self) -> bool:
        """Whether the registered stage is another profile's."""
        return self.registered is not None and self.registered.model != self.model

    def here(self) -> bool:
        """Whether a stage of this profile is registered (Windows) or runs."""
        if self.service:
            return self.registered is not None and not self.elsewhere()
        return self.engine.running() is not None

    def contradicts(self) -> bool:
        """Whether this profile recorded a setup and the registered stage is not that one.

        A record from before setup noted the program cannot differ in it.
        """
        if self.registered is None or self.state.half is None:
            return False
        recorded = (self.state.half, self.state.peer, self.model)
        program = self.state.program or str(self.registered.program)
        return (*recorded, Path(program)) != self.registered

    def peer_is(self, node: str, paired: Iterable[Mapping[str, Any]]) -> bool | None:
        """Whether the stage was set up with the paired `node`; without a stage, the record.

        Returns:
            bool | None: None when a stage is here and nothing tells: its record is another setup's,
                or the peer's name, all that an older record has, is not the name of exactly one
                paired node.
        """
        here = self.here()
        if here and self.contradicts():
            return None
        peer, known = self.state.peer, self.state.peer_node
        if here and self.registered and self.state.half is None:  # the record is gone
            peer, known = self.registered.peer, ""
        if known:
            return known == node
        named = {item["node"] for item in paired if peer in (item["name"], item["node"])}
        if named == {node}:
            return True
        return None if here and (node in named or not named) else False
