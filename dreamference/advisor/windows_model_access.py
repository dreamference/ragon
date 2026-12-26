"""The read access to the model folder that the Advisor's setup gives the service's account.

The folder is the user's. An administrator may have allowed the same account to read it, by an entry
that is equal to setup's own. So the box keeps a record of the folders that setup itself added its
entry to, and only that entry is ever taken away. The record is in the box's Advisor folder, because
the removal may run in another profile than the setup did.
"""

from pathlib import Path
from typing import Final

from dreamference.advisor.windows_access_list import WindowsAccessList

RECORD_NAME: Final = "model-access.txt"


class WindowsModelAccess:
    """Gives one account read access to model folders and takes back what it gave."""

    def __init__(self, box: Path, sid: str) -> None:
        """Takes the box's Advisor folder, where the record is, and the account."""
        self._record = box / RECORD_NAME
        self._sid = sid

    def _given(self) -> list[Path]:
        """The folders that have setup's own entry."""
        try:
            return [Path(line) for line in self._record.read_text("utf-8").splitlines()]
        except FileNotFoundError:
            return []

    def _keep(self, folders: list[Path]) -> None:
        if not folders:
            self._record.unlink(missing_ok=True)
            return
        staging = self._record.with_suffix(".tmp")
        staging.write_text("".join(f"{each}\n" for each in folders), encoding="utf-8")
        staging.replace(self._record)

    def give(self, model: Path) -> None:
        """Lets the account read `model`; an entry that is there already is left as it is.

        The record goes first: a setup that is cut off in between leaves no entry without it.

        Raises:
            OSError: The access list or the record could not be read or written.
        """
        if WindowsAccessList.lets_read(model, self._sid):
            return
        others = [each for each in self._given() if each != model]
        self._keep([*others, model])
        try:
            WindowsAccessList.grant_read(model, self._sid)
        except OSError:
            if not WindowsAccessList.lets_read(model, self._sid):
                self._keep(others)  # who adds it by hand now keeps it
            raise

    def take_back(self, model: Path) -> list[Path]:
        """Takes setup's own entries away, also when the account is gone.

        Returns:
            list[Path]: Those folders, and `model`, that the account may still read by somebody
                else's entry.

        Raises:
            OSError: The access list or the record could not be read or written.
        """
        given = self._given()
        for at, folder in enumerate(given):
            if folder.is_dir():
                WindowsAccessList.revoke_read(folder, self._sid)
            self._keep(given[at + 1 :])
        return [
            each
            for each in dict.fromkeys([*given, model])
            if each.is_dir() and WindowsAccessList.lets_read(each, self._sid)
        ]
