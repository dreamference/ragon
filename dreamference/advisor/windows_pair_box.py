"""What was read on one box of the Windows advisor pair."""

from dataclasses import dataclass
from typing import Final

DEDICATED_MIB: Final = 96 * 1024


@dataclass(frozen=True)
class WindowsPairBox:
    """The readings in MiB; a commit or page file of None was not read."""

    dedicated_mib: int = DEDICATED_MIB
    in_use_mib: int = 0
    commit_mib: int | None = None
    page_file_mib: int | None = None

    def check(self) -> None:
        """Refuses a box that cannot be judged.

        Raises:
            ValueError: A reading cannot be right.
        """
        if self.dedicated_mib <= 0:
            raise ValueError(f"{self.dedicated_mib} MiB is not a dedicated memory size")
        if not 0 <= self.in_use_mib <= self.dedicated_mib:
            raise ValueError(f"{self.in_use_mib} MiB is not a reading of memory in use")
        if self.commit_mib is not None and self.commit_mib < 0:
            raise ValueError(f"{self.commit_mib} MiB is not a reading of free commit")
        if self.page_file_mib is not None and self.page_file_mib < 0:
            raise ValueError(f"{self.page_file_mib} MiB is not a page file size")
