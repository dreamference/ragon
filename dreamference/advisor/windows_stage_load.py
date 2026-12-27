"""Waits until the Windows stage has loaded its half, as the service itself says it."""

from time import monotonic, sleep
from typing import Final

from dreamference.advisor.state import AdvisorState
from dreamference.advisor.windows_pair_files import STOPPED, WindowsPairFiles
from dreamference.advisor.windows_service_manager import WindowsServiceManager

LOAD_WAIT_S: Final[float] = 900.0  # as long as a Linux half may take (`START_WAIT_S`)
AWAY_WAIT_S: Final[float] = 60.0  # stage 0 looks for its peer again every two seconds
LOOK_EVERY_S: Final[float] = 0.5
# A lost link ends no stage that has loaded (`record` in advisor_answers.rs has the same rule).
LOADED: Final = {0: ("loaded", "up", "down"), 1: ("listening", "up", "down")}
AWAY: Final = "was not found on the network"  # advisor_stage.rs: stage 0 has no engine yet
FAILED: Final = "the stage did not load the model{why}"
ENDED: Final = "the stage said that it had loaded the model, but its service does not run any more"


class WindowsStageLoad:
    """The service manager calls a service running that has not begun to read the model."""

    def __init__(self, manager: WindowsServiceManager, state: AdvisorState) -> None:
        """Args: manager: Has the service. state: What the setup records of the stage it starts."""
        self._manager = manager
        self._files = WindowsPairFiles(manager)
        self._state = state
        self._half = state.half or 0

    def wait(self) -> None:
        """Returns once the start that runs now has itself said that its half is loaded.

        What the service says counts only for the start of the service that runs (`health` asks for
        it), so the words of an earlier run, of a killed service that left "up", or of a start that
        has ended since are no proof. "It runs" is read again after the report: a stage that said it
        had loaded and is gone proves nothing.

        Raises:
            RuntimeError: It ended, or did not say so in time.
            OSError: The service manager did not answer.
        """
        begun = monotonic()
        while True:
            start = self._manager.running_start()
            state, why = self._files.health(self._state, start) if start else (STOPPED, "")
            away = why.endswith(AWAY)
            loaded = state in LOADED[self._half] and not away
            if loaded:
                if start and self._manager.running_start() == start:
                    return
                raise RuntimeError(ENDED)
            waited = monotonic() - begun
            if not start or waited > (AWAY_WAIT_S if away else LOAD_WAIT_S):
                raise RuntimeError(FAILED.format(why=why and f" ({why})"))
            sleep(LOOK_EVERY_S)
