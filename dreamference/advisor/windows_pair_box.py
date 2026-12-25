"""What was read on one box of the Windows advisor pair, and why a half would not load there."""

from dataclasses import dataclass
from typing import Final

DEDICATED_MIB: Final = 96 * 1024
# A box set to 96 GiB may read up to 256 MiB less.
CARVE_OUT_MIB: Final = DEDICATED_MIB - 256
# What a half leaves free of the GPU's memory: the desktop's share, the driver's headroom and what
# the plan does not count. So only what other programs are measured to hold comes off beside it.
RESERVE_MIB: Final = 12 * 1024
# Left for what the plan cannot count: the driver rounds up about 65 separate buffers (cache,
# scratch, rows). That adds 1.3 MB if it rounds to 64 KiB, and 69 MB if it rounds to 2 MiB.
DRIVER_MIB: Final = 64
# What a half leaves of the computer's memory and of the memory Windows can still commit.
HOST_RESERVE_MIB: Final = 10 * 1024
# The four upload windows of 64 MiB, pinned in the computer's memory.
WINDOWS_MIB: Final = 256
# What the named page file has above the shortfall: 512 MiB for the check's rows, 256 for a peak
# above the plan, and other programs' changes, 572 MiB in 95 minutes on an idle box.
PAGE_FILE_SPARE_MIB: Final = 2_048


@dataclass(frozen=True)
class WindowsPairBox:
    """The readings in MiB; None was not read, and a box with a missing limit is never accepted.

    The engine's check reads the counters of the box it runs on, and no engine this product pins has
    it, so the planner has the rule a second time. One table of cases holds both to the same words:
    tests/fixtures/advisor/windows_pair_memory.json, whose answers the engine itself writes.
    """

    dedicated_mib: int | None = None
    in_use_mib: int | None = None
    host_mib: int | None = None
    commit_mib: int | None = None
    process_commit_mib: int | None = None
    page_file_mib: int | None = None

    def refusal(self, planned_mib: int, rows_mib: int = 0) -> str:
        """Why the engine would not load `planned_mib` here, in its words; empty when it would.

        `rows_mib` is the host memory the engine's check of a half holds beside the plan.
        """
        total, held = self.dedicated_mib, self.in_use_mib
        if total is None or held is None or total <= 0 or not 0 <= held <= total:
            return self._not_known("the GPU's dedicated memory and its use")
        host, commit, process = self.host_mib, self.commit_mib, self.process_commit_mib
        if host is None or host < 0:
            return self._not_known("available host memory")
        if commit is None or commit < 0:
            return self._not_known("available system commit")
        if process is None or process < 0:
            return self._not_known("available process commit")
        return (
            self._gpu_refusal(planned_mib, total, held)
            or self._host_refusal(rows_mib, host)
            or self._commit_refusal(planned_mib + rows_mib, commit, process)
        )

    @staticmethod
    def _not_known(reading: str) -> str:
        return (
            f"{reading}: not known, and the stage does not load without it. Read this computer's "
            "memory again."
        )

    @staticmethod
    def _gpu_refusal(planned: int, total: int, held: int) -> str:
        if total < CARVE_OUT_MIB:
            return (
                f"dedicated GPU memory: the adapter has {total} MiB and the stage needs at least "
                f"{CARVE_OUT_MIB} MiB. Set the dedicated GPU memory to 96 GiB."
            )
        free, spare = total - held, RESERVE_MIB + DRIVER_MIB
        if (short := planned + spare - free) <= 0:
            return ""
        return (
            f"dedicated GPU memory: the stage plans {planned} MiB and must leave {spare} MiB free, "
            f"but only {free} of {total} MiB is free and other programs hold {held} MiB: short by "
            f"{short} MiB, which would spill into shared memory. Close what else uses the GPU."
        )

    @staticmethod
    def _host_refusal(rows: int, host: int) -> str:
        need = HOST_RESERVE_MIB + WINDOWS_MIB + rows
        if host >= need:
            return ""
        return (
            f"host memory: {host} MiB is available and the stage needs {need} MiB: short by "
            f"{need - host} MiB. Close other programs."
        )

    def _commit_refusal(self, planned: int, commit: int, process: int) -> str:
        need = planned + HOST_RESERVE_MIB
        plan = f"the stage plans {planned} MiB and must leave {HOST_RESERVE_MIB} MiB, but"
        if commit < need:
            return (
                f"system commit: {plan} only {commit} MiB is available: short by {need - commit} "
                f"MiB. {self._page_file_advice(need - commit)}"
            )
        if process < need:
            return (
                f"process commit: {plan} this process can commit only {process} MiB: short by "
                f"{need - process} MiB. Remove the memory limit of the Windows job that starts it."
            )
        return ""

    def _page_file_advice(self, short: int) -> str:
        """The Windows setting, and the size to enter when the present size is known."""
        wanted = short + PAGE_FILE_SPARE_MIB
        if self.page_file_mib is None or self.page_file_mib < 0:
            now, enter = f"Enlarge that computer's page file by at least {wanted} MB", ""
        else:
            size = -(-(self.page_file_mib + wanted) // 1024) * 1024
            now = f"The page file is {self.page_file_mib} MB now"
            enter = f", then enter {size} MB as both the initial and the maximum size"
        return (
            f"{now}. The size that Windows manages does not grow in time for this load. In Windows, "
            "open System, Advanced system settings, Performance, Settings, Advanced, Virtual "
            "memory, Change. Turn off the automatic size and choose Custom size"
            f"{enter}."
        )
