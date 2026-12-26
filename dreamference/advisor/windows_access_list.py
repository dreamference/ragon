"""The entries of a Windows access list that the Advisor adds and takes away, each one by itself.

`icacls` replaces or removes all that an account is allowed, and looks the account up first, which
fails once its service is gone. .NET joins neighbouring entries of one account when it reads a list.
So the list is read and written in the words Windows keeps it in, where every entry stays apart.
Windows keeps only one of two equal entries, so what must be told apart must differ.
"""

import re
from pathlib import Path
from typing import Final

from dreamference.node.service_key import NULL_DACL_TOKEN, set_windows_dacl, windows_dacl

READS: Final = "0x1200a9"  # read and execute
CHANGES: Final = "0x1301bf"  # read, write, execute and delete
READS_AND_WRITES: Final = "0x12019f"
# `READS` in two parts, for a folder that is the user's. Windows adds up what the entries of an account
# allow. Neither part is a right that a tool writes (read is 0x120089, execute 0x1200a0), so the two
# are the mark that a removal goes by. Setup writes both at once and refuses a folder that has one
# without the other. They are no proof of who wrote them: an equal pair that somebody wrote by hand
# goes too. It names only the service's account, which goes with the service.
_READS_IN_TWO: Final = ("0x120081", "0x1200a8")
# Of each kind there is one for all rights, one for one property (O) and one on a condition (X, Z).
_DENIES: Final = ("D", "OD", "XD")
_ALLOWS: Final = ("A", "OA", "XA", "ZA")
_MARKS: Final = re.compile(r"\"[^\"]*(?:\"|$)|[()]")  # a quoted text as a whole, or a parenthesis
_DEEPER: Final = {"(": 1, ")": -1}
_INHERITED: Final = "ID"
_ALL_IN_IT: Final = "OICI"
_WHO: Final = 5  # the field of an entry that names the account
_ADMINISTRATORS: Final = ("SY", "BA")


class WindowsAccessList:
    """Changes the Advisor's own entries of an access list and leaves everybody else's as they are."""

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
    def _own(cls, sid: str) -> list[str]:
        """The two entries that let `sid` read a folder that is not the Advisor's."""
        return [cls._entry(rights, sid) for rights in _READS_IN_TWO]

    @classmethod
    def grant_read(cls, folder: Path, sid: str) -> None:
        """Lets `sid` read the folder and all in it, also where another entry does so already.

        Raises:
            OSError: The list could not be read or written, the folder has none, or it has one of
                the two entries without the other. Nothing was changed then.
        """
        cls._add(folder, sid, cls._own(sid))

    @classmethod
    def check_read(cls, folder: Path, sid: str) -> None:
        """Refuses a folder that `grant_read` would refuse for a lone entry, and changes nothing.

        Raises:
            OSError: The list could not be read, or has one of the two entries without the other.
        """
        cls._has(folder, sid, cls._own(sid), cls._read(folder)[1])

    @classmethod
    def grant_file(cls, path: Path, sid: str) -> None:
        """Lets `sid` read and write one file, beside what the file inherits.

        Raises:
            OSError: The list could not be read or written, or the file has none.
        """
        cls._add(path, sid, [cls._entry(READS_AND_WRITES, sid, flags="")])

    @classmethod
    def _has(cls, path: Path, sid: str, own: list[str], entries: list[str]) -> bool:
        """Whether all of `own` are among the entries.

        Windows keeps one of two equal entries. So if setup added the rest of `own` to somebody
        else's lone entry, a removal could not leave that one.

        Raises:
            OSError: Only a part of them is there.
        """
        there = [each for each in own if each in entries]
        if there and there != own:
            raise OSError(
                f"The access list of {path} has an entry for the Advisor's service that setup did "
                f'not leave there like this, so nothing was changed on it: `icacls "{path}"` shows '
                f'it, and `icacls "{path}" /remove:g *{sid}` takes away all that this service is '
                "allowed there; then run the setup again."
            )
        return bool(there)

    @classmethod
    def _add(cls, path: Path, sid: str, own: list[str]) -> None:
        """Adds `own` in one change, unless they are there."""
        says, entries = cls._read(path)
        if NULL_DACL_TOKEN in says:  # open to all: a first entry would shut everyone else out
            raise OSError(f"{path} has no access list.")
        if cls._has(path, sid, own, entries):
            return
        # Windows wants its own entries before the inherited ones.
        inherited = [at for at, each in enumerate(entries) if cls._kind(each)[1]]
        at = inherited[0] if inherited else len(entries)
        entries[at:at] = own
        set_windows_dacl(path, says + "".join(entries))

    @classmethod
    def revoke_read(cls, folder: Path, sid: str) -> bool:
        """Takes the two entries of `grant_read` away, also when no account has `sid` any more.

        It is one change, and without both of them there is none: what a tool joined them into
        could be somebody else's.

        Returns:
            bool: Whether an entry that was made on this folder still allows `sid` something.

        Raises:
            OSError: The list could not be read or written.
        """
        says, entries = cls._read(folder)
        own = cls._own(sid)
        if all(each in entries for each in own):
            for each in own:
                entries.remove(each)
            set_windows_dacl(folder, says + "".join(entries))
        return any(cls._allows(each, sid) for each in entries)

    @classmethod
    def _allows(cls, entry: str, sid: str) -> bool:
        kind, inherited = cls._kind(entry)
        return kind in _ALLOWS and not inherited and entry.strip("()").split(";")[_WHO] == sid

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
