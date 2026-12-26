"""Waits until the Windows stage has loaded its half, as the service itself says it."""

from time import monotonic, sleep
from typing import Final

from dreamference.advisor.state import AdvisorState
from dreamference.advisor.windows_pair_files import WindowsPairFiles
from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.advisor.windows_stage_report import STOPPED, WindowsStageReport

LOAD_WAIT_S: Final[float] = 900.0  # as long as a Linux half may take (`START_WAIT_S`)
AWAY_WAIT_S: Final[float] = 60.0  # stage 0 looks for its peer again every two seconds
LOOK_EVERY_S: Final[float] = 0.5
# A lost link ends no stage that has loaded (`record` in advisor_answers.rs has the same rule).
LOADED: Final = {0: ("loaded", "up", "down"), 1: ("listening", "up", "down")}
AWAY: Final = "was not found on the network"  # advisor_stage.rs: stage 0 has no engine yet
FAILED: Final = "the stage did not load the model{why}"
SILENT: Final = "its service left no whole and current report"
ENDED: Final = "the stage said that it had loaded the model, but its service does not run any more"


class WindowsStageLoad:
    """The service manager calls a service running that has not begun to read the model."""

    def __init__(self, manager: WindowsServiceManager, state: AdvisorState) -> None:
        """Args: manager: Has the service. state: What the setup records of the stage it starts."""
        self._manager = manager
        self._files = WindowsPairFiles(manager)
        self._half = state.half or 0
        self._asked = (*LOADED[self._half], STOPPED)  # when a report says this, who runs is asked
        self._stage = (self._half, state.build, state.manifest, state.split)
        self._earlier = ""

    def begin(self) -> None:
        """Sees to it that no word of an earlier run counts; a killed service left "up" there.

        A service that runs goes on renewing its report, and may end before the start, which then runs
        the stage anew. So its instance is remembered.

        Raises:
            OSError: The service manager did not answer, or the file could not be written.
        """
        self._earlier = self._manager.instance()
        if not self._earlier:
            self._files.forget_health()

    def wait(self) -> None:
        """Returns once the instance that runs now has itself said that its half is loaded.

        "It runs" and "it has loaded" are only joined when both are of one instance. The report is
        read first, so the instance that wrote it was still there after it.

        Raises:
            RuntimeError: It ended, or did not say so in time.
            OSError: The service manager did not answer.
        """
        start = monotonic()
        runs = seen = ""  # the instance that runs, and the last one that did
        while True:
            report = self._report()
            if not report or report.instance != seen or report.state in self._asked:
                runs = self._manager.instance()
                seen = runs or seen
            if report and not self._counts(report, seen):
                report = None
            state, why = (report.state, report.why) if report else ("", SILENT)
            away = why.endswith(AWAY)
            loaded = state in LOADED[self._half] and not away
            if loaded and runs:
                return
            if loaded:
                raise RuntimeError(ENDED)
            waited = monotonic() - start
            if not runs or waited > (AWAY_WAIT_S if away else LOAD_WAIT_S):
                raise RuntimeError(FAILED.format(why=why and f" ({why})"))
            sleep(LOOK_EVERY_S)

    def _counts(self, report: WindowsStageReport, seen: str) -> bool:
        """Whether the report is of this start; `seen` is the last instance that was seen to run.

        One that ended before anybody saw it run counts for its reason, unless it was there before.
        """
        return report.instance == seen if seen else report.instance != self._earlier

    def _report(self) -> WindowsStageReport | None:
        """The report of this very stage; one of any other proves nothing."""
        report = self._files.report()
        if report is None:
            return None
        stage = (report.half, report.build, report.manifest, report.split)
        return report if stage == self._stage else None
