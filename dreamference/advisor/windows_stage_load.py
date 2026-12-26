"""Waits until the Windows stage has loaded its half, as the service itself says it."""

from time import monotonic, sleep
from typing import Final

from dreamference.advisor.windows_pair_files import STOPPED, WindowsPairFiles
from dreamference.advisor.windows_service_manager import WindowsServiceManager

LOAD_WAIT_S: Final[float] = 900.0  # as long as a Linux half may take (`START_WAIT_S`)
AWAY_WAIT_S: Final[float] = 60.0  # stage 0 looks for its peer again every two seconds
LOOK_EVERY_S: Final[float] = 0.5
# A lost link ends no stage that has loaded (`record` in advisor_answers.rs has the same rule).
LOADED: Final = {0: ("loaded", "up", "down"), 1: ("listening", "up", "down")}
AWAY: Final = "was not found on the network"  # advisor_stage.rs: stage 0 has no engine yet
FAILED: Final = "the stage did not load the model{why}, so it was stopped"


class WindowsStageLoad:
    """The service manager calls a service running that has not begun to read the model."""

    def __init__(self, manager: WindowsServiceManager, half: int) -> None:
        """Args: manager: Has the service. half: The half that it runs."""
        self._manager = manager
        self._files = WindowsPairFiles(manager)
        self._half = half

    def begin(self) -> None:
        """Deletes the last word of an earlier run; a service that was killed left "up" there.

        Raises:
            OSError: The service manager did not answer, or the file could not be written.
        """
        if not self._manager.healthy():
            self._files.forget_health()

    def wait(self) -> None:
        """Returns once the service says that its half is loaded.

        Raises:
            RuntimeError: It ended, or did not say so in time.
            OSError: The service manager did not answer.
        """
        start = monotonic()
        while True:
            said, why = self._files.health()
            away = why.endswith(AWAY)
            if said in LOADED[self._half] and not away:
                return
            waited = monotonic() - start
            ended = said == STOPPED or (not said and not self._manager.healthy())
            if ended or waited > (AWAY_WAIT_S if away else LOAD_WAIT_S):
                raise RuntimeError(FAILED.format(why=why and f" ({why})"))
            sleep(LOOK_EVERY_S)
