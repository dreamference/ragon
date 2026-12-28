"""Night Shift: coding tasks queued with `/night add` run overnight.

Each runs in its own git worktree and leaves a branch and a morning report
(specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md).
"""

from dreamference.night_shift.archive_outcome import ArchiveOutcome
from dreamference.night_shift.autofill_candidate import AutofillCandidate
from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours
from dreamference.night_shift.chooser_candidate import ChooserCandidate
from dreamference.night_shift.night_shift_admin import NightShiftAdmin
from dreamference.night_shift.night_shift_archive import NightShiftArchive
from dreamference.night_shift.night_shift_autofill import NightShiftAutofill
from dreamference.night_shift.night_shift_automations import NightShiftAutomations
from dreamference.night_shift.night_shift_best_of_n import NightShiftBestOfN
from dreamference.night_shift.night_shift_chooser import NightShiftChooser
from dreamference.night_shift.night_shift_compaction_audit import NightShiftCompactionAudit
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_idle_window import NightShiftIdleWindow
from dreamference.night_shift.night_shift_index import NightShiftIndex
from dreamference.night_shift.night_shift_migrate import NightShiftMigrate
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_recurring import NightShiftRecurring
from dreamference.night_shift.night_shift_remote import NightShiftRemote
from dreamference.night_shift.night_shift_report import NightShiftReport
from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.night_shift.night_shift_scheduler import NightShiftScheduler
from dreamference.night_shift.night_shift_settings import NightShiftSettings
from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
from dreamference.night_shift.strategy_hints import StrategyHints

__all__ = [
    "ArchiveOutcome",
    "AutofillCandidate",
    "BackgroundQuietHours",
    "ChooserCandidate",
    "NightShiftAdmin",
    "NightShiftArchive",
    "NightShiftAutofill",
    "NightShiftAutomations",
    "NightShiftBestOfN",
    "NightShiftChooser",
    "NightShiftCompactionAudit",
    "NightShiftHost",
    "NightShiftIdleWindow",
    "NightShiftIndex",
    "NightShiftMigrate",
    "NightShiftQueue",
    "NightShiftRecurring",
    "NightShiftRemote",
    "NightShiftReport",
    "NightShiftRunner",
    "NightShiftScheduler",
    "NightShiftSettings",
    "NightShiftTaskRun",
    "StrategyHints",
]
