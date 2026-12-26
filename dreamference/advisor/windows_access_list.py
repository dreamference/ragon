"""The entries of a Windows access list that the Advisor adds and takes away, each one by itself.

`icacls` replaces or removes all that an account is allowed, and looks the account up first, which
fails once its service is gone. .NET joins neighbouring entries of one account when it reads a list.
So the list is read and written in the words Windows keeps it in, where every entry stays apart.
"""

import re
from pathlib import Path
from typing import Final

from dreamference.node.service_key import NULL_DACL_TOKEN, set_windows_dacl, windows_dacl

_DENIED: Final = re.compile(r"\(D;(?P<flags>[^;()]*);[^()]*\)")
_INHERITED_ENTRY: Final = re.compile(r"\([^;()]*;[^;()]*ID[^;()]*;")
_INHERITED: Final = "ID"
_ADMINISTRATORS: Final = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"


class WindowsAccessList:
    """Changes one entry of a folder's access list and leaves everybody else's as they are."""

    @staticmethod
    def _reads(sid: str) -> str:
        """Read and execute for the folder and all in it: what `icacls` calls (OI)(CI)RX."""
        return f"(A;OICI;0x1200a9;;;{sid})"

    @classmethod
    def grant_read(cls, folder: Path, sid: str) -> None:
        """Adds the entry that lets `sid` read `folder`, unless it is there.

        Raises:
            OSError: The list could not be read or written, or the folder has none.
        """
        entries = windows_dacl(folder)
        if NULL_DACL_TOKEN in entries:  # open to all: a first entry would shut everyone else out
            raise OSError(f"The folder {folder} has no access list.")
        if cls._reads(sid) in entries:
            return
        inherited = _INHERITED_ENTRY.search(entries)  # Windows wants its own entries before these
        at = inherited.start() if inherited else len(entries)
        set_windows_dacl(folder, entries[:at] + cls._reads(sid) + entries[at:])

    @classmethod
    def revoke_read(cls, folder: Path, sid: str) -> None:
        """Takes exactly that entry away, also when no account has `sid` any more.

        Raises:
            OSError: The list could not be read or written.
        """
        entries = windows_dacl(folder)
        if cls._reads(sid) in entries:
            set_windows_dacl(folder, entries.replace(cls._reads(sid), ""))

    @staticmethod
    def close(folder: Path) -> None:
        """Leaves `folder` to administrators and the system, and keeps what was denied on it.

        All else that was allowed goes, for the files in it are secret; a denial opens nothing.

        Raises:
            OSError: The list could not be read or written.
        """
        denied = [
            entry[0]
            for entry in _DENIED.finditer(windows_dacl(folder))
            if _INHERITED not in entry["flags"]
        ]
        set_windows_dacl(folder, f"D:P{''.join(denied)}{_ADMINISTRATORS}")
