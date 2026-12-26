"""The entries of a Windows access list that the Advisor adds and takes away, each one by itself.

`icacls` replaces or removes all that an account is allowed, and looks the account up first, which
fails once its service is gone. .NET joins neighbouring entries of one account when it reads a list.
So the list is read and written in the words Windows keeps it in, where every entry stays apart.
"""

import re
from pathlib import Path
from typing import Final

from dreamference.node.service_key import NULL_DACL_TOKEN, set_windows_dacl, windows_dacl

READS: Final = "0x1200a9"  # read and execute
CHANGES: Final = "0x1301bf"  # read, write, execute and delete
READS_AND_WRITES: Final = "0x12019f"
# Of each kind there is one for all rights, one for one property (O) and one on a condition (X, Z).
_DENIES: Final = ("D", "OD", "XD")
_ALLOWS: Final = ("A", "OA", "XA", "ZA")
_MARKS: Final = re.compile(r"\"[^\"]*(?:\"|$)|[()]")  # a quoted text as a whole, or a parenthesis
_DEEPER: Final = {"(": 1, ")": -1}
_INHERITED: Final = "ID"
_ALL_IN_IT: Final = "OICI"
_ADMINISTRATORS: Final = ("SY", "BA")


class WindowsAccessList:
    """Changes one entry of an access list and leaves everybody else's as they are."""

    @staticmethod
    def _entry(rights: str, sid: str, flags: str = _ALL_IN_IT) -> str:
        """Lets `sid` have `rights`; by default on the folder and all in it."""
        return f"(A;{flags};{rights};;;{sid})"

    @staticmethod
    def _read(path: Path) -> tuple[str, list[str]]:
        """What the list says of itself, and its entries in their order.

        A condition holds parentheses and quoted text of its own, so an entry ends where the
        parenthesis that began it closes.

        Raises:
            OSError: The list could not be read.
        """
        words = windows_dacl(path)
        entries, start, depth = [], 0, 0
        for mark in _MARKS.finditer(words):
            start = start if depth else mark.start()
            depth += _DEEPER.get(mark[0], 0)
            if not depth:
                entries.append(words[start : mark.end()])
        says = words.partition("(")[0]
        if says + "".join(entries) != words:
            raise OSError(f"The access list of {path} has an entry that setup cannot read.")
        return says, entries

    @staticmethod
    def _kind(entry: str) -> tuple[str, bool]:
        """The kind of an entry, and whether it came from the folder above."""
        kind, flags, _ = entry[1:].split(";", 2)
        return kind, _INHERITED in flags

    @classmethod
    def lets_read(cls, folder: Path, sid: str) -> bool:
        """Whether the list has the entry that `grant_read` adds, whoever made it.

        Raises:
            OSError: The list could not be read.
        """
        return cls._entry(READS, sid) in cls._read(folder)[1]

    @classmethod
    def grant_read(cls, folder: Path, sid: str) -> None:
        """Lets `sid` read the folder and all in it.

        Raises:
            OSError: The list could not be read or written, or the folder has none.
        """
        cls._add(folder, cls._entry(READS, sid))

    @classmethod
    def grant_file(cls, path: Path, sid: str) -> None:
        """Lets `sid` read and write one file, beside what the file inherits.

        Raises:
            OSError: The list could not be read or written, or the file has none.
        """
        cls._add(path, cls._entry(READS_AND_WRITES, sid, flags=""))

    @classmethod
    def _add(cls, path: Path, entry: str) -> None:
        says, entries = cls._read(path)
        if NULL_DACL_TOKEN in says:  # open to all: a first entry would shut everyone else out
            raise OSError(f"{path} has no access list.")
        if entry in entries:
            return
        # Windows wants its own entries before the inherited ones.
        inherited = [at for at, each in enumerate(entries) if cls._kind(each)[1]]
        entries.insert(inherited[0] if inherited else len(entries), entry)
        set_windows_dacl(path, says + "".join(entries))

    @classmethod
    def revoke_read(cls, folder: Path, sid: str) -> None:
        """Takes one such entry away, also when no account has `sid` any more.

        Raises:
            OSError: The list could not be read or written.
        """
        says, entries = cls._read(folder)
        if cls._entry(READS, sid) in entries:
            entries.remove(cls._entry(READS, sid))
            set_windows_dacl(folder, says + "".join(entries))

    @classmethod
    def close(cls, folder: Path, sid: str = "", rights: str = "") -> None:
        """Leaves `folder` to administrators, the system and `sid`, and keeps what was denied on it.

        All else that was allowed goes, for the files in it are secret; a denial opens nothing. What
        came from the folder above goes too, for it still stands there. It is one change, so the
        folder is never open to more than that.

        Raises:
            OSError: The list could not be read or written, or has an entry of a kind that is not
                known. Nothing was changed then.
        """
        kept = []
        for entry in cls._read(folder)[1]:
            kind, inherited = cls._kind(entry)
            if inherited:
                continue
            if kind not in _DENIES + _ALLOWS:
                raise OSError(f"The access list of {folder} has an entry that setup cannot read.")
            if kind in _DENIES:
                kept.append(entry)
        kept += [cls._entry("FA", who) for who in _ADMINISTRATORS]
        if sid:
            kept.append(cls._entry(rights, sid))
        set_windows_dacl(folder, f"D:P{''.join(kept)}")
