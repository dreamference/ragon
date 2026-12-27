"""Tells the user which entries of the Advisor stay on the disk after a setup or a removal."""

import os
import stat
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.advisor import known_folder
from dreamference.advisor.link_authorization import GATE_REL
from dreamference.advisor.not_the_record_error import NotTheRecordError
from dreamference.advisor.private_place import PRIVATE, UNREAD, PrivatePlace
from dreamference.advisor.purge_record import NAME, PurgeRecord

STAYS: Final[str] = "What stays in {folder}: {names}."
UNKNOWN: Final[str] = "What stays in {folder} is not known: {why}."
RECORD: Final[str] = "tells a setup that still runs that its model was deleted"
NOT_RECORD: Final[str] = "not the Advisor's record of the purges"
LINK: Final[str] = "a link"
NOT_READ: Final[str] = "it could not be read: {error}"
BOX: Final[str] = "the Advisor's folder of this box"


def _why(error: OSError) -> str:
    """The system's words; an error that has none says something itself."""
    return error.strerror or str(error)


def _shown(name: str) -> str:
    """The name as one word of the line: what a terminal cannot show is written out."""
    return name if name.isprintable() else name.encode("unicode_escape").decode("ascii")


class WhatStays:
    """Reads the folders themselves, so nothing is left out, whoever put it there.

    What is said of an entry is only what was read of it. What the system refuses to show is named
    with the system's reason. No failed read ends the report: it is told in the place of what it would
    have given, and an entry that is gone by then is left out.
    """

    def __init__(self, root: Path, model: Path, box: Callable[[], Path] | None) -> None:
        """Binds the folders.

        Args:
            root: The Advisor's folder.
            model: The model folder in it.
            box: Asks the system for the folder that every profile of a Windows box shares.
        """
        self._root = root
        self._model = model
        self._box = box

    def lines(self) -> list[str]:
        """One line for each folder with something in it, or whose contents nobody could read."""
        lines = self._folder(self._root)
        if self._box:
            try:
                lines += self._folder(self._box())
            except OSError as error:
                lines.append(UNKNOWN.format(folder=BOX, why=_why(error)))
            lines += self._gate(Path.home() / GATE_REL)
        return lines

    def _folder(self, folder: Path) -> list[str]:
        try:
            names = [each.name for each in folder.iterdir()]
        except FileNotFoundError:
            return []
        except OSError as error:
            why = UNREAD.format(error=_why(error))
            return [UNKNOWN.format(folder=folder, why=why)]
        found: dict[str, str] = {}
        for name in names:
            found |= self._entry(folder / name)
        told = ", ".join(
            f"{_shown(name)} ({found[name]})" if found[name] else _shown(name)
            for name in sorted(found)
        )
        return [STAYS.format(folder=folder, names=told)] if found else []

    @staticmethod
    def _gate(gate: Path) -> list[str]:
        try:
            gate.lstat()
        except FileNotFoundError:
            return []
        except OSError as error:
            return [UNKNOWN.format(folder=gate, why=NOT_READ.format(error=_why(error)))]
        return [STAYS.format(folder=gate.parent, names=gate.name)]

    def _entry(self, path: Path) -> dict[str, str]:
        """The entry's name and what there is to say of it; for the model folder also what is in it.

        Of the model's own files nothing is said: `status` does that.
        """
        try:
            if path == self._root / NAME:
                return {path.name: self._record()}
            if path == self._model:
                return self._model_folder()
            return {path.name: self._own_folder(path)[0] if self._own(path.name) else ""}
        except FileNotFoundError:  # gone since the folder was listed
            return {}
        except OSError as error:
            return {path.name: NOT_READ.format(error=_why(error))}

    def _record(self) -> str:
        try:
            PurgeRecord(self._root).read()
        except NotTheRecordError:
            return NOT_RECORD
        return RECORD

    def _model_folder(self) -> dict[str, str]:
        said, names = self._own_folder(self._model)
        if said == LINK:  # setup's own folder is then in the one that it leads to
            try:
                names = [each.name for each in self._model.iterdir()]
            except FileNotFoundError:
                names = []
            except OSError as error:
                said = f"{LINK}; {UNREAD.format(error=_why(error))}"
        elif names is not None:
            said = ""
        found = {self._model.name: said}
        for name in names or []:
            if self._own(name):
                inside = self._entry(self._model / name)
                found |= {f"{self._model.name}/{each}": why for each, why in inside.items()}
        return found

    @staticmethod
    def _own(name: str) -> bool:
        return name.startswith(PRIVATE.removesuffix("private"))

    @staticmethod
    def _own_folder(path: Path) -> tuple[str, list[str] | None]:
        """What `path` is, from one look at the entry and one listing, and the names that this gave.

        Raises:
            FileNotFoundError: It is not there any more.
            OSError: The system refuses the look at it.
        """
        status = path.lstat()
        if stat.S_ISREG(status.st_mode):
            return "a file", None
        folder = known_folder.real_folder(status)
        try:
            names = [each.name for each in path.iterdir()] if folder else None
            if folder and not os.path.samestat(status, path.lstat()):
                return "it was exchanged while it was read", None
        except FileNotFoundError:
            raise
        except OSError as error:
            return UNREAD.format(error=_why(error)), None
        if names is None:
            link = stat.S_ISLNK(status.st_mode) or stat.S_ISDIR(status.st_mode)  # or a junction
            return LINK if link else "not a folder", None
        again = known_folder.PINS and path.name == PRIVATE and PrivatePlace.fits(status)
        return PrivatePlace.contents(names, again=again), names
