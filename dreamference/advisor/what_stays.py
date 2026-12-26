"""Tells the user which entries of the Advisor stay on the disk after a setup or a removal."""

from pathlib import Path
from typing import Final

from dreamference.advisor.link_authorization import GATE_REL
from dreamference.advisor.private_place import PRIVATE
from dreamference.advisor.purge_record import NAME

STAYS: Final[str] = "What stays in {folder}: {names}."
EMPTY: Final[str] = "empty; the next setup uses it again"
WHY: Final[dict[str, str]] = {
    NAME: "tells a setup that still runs that its model was deleted",
}


class WhatStays:
    """Reads the folders themselves, so nothing is left out, whoever put it there."""

    def __init__(self, root: Path, model: Path, box: Path | None) -> None:
        """Args: root: The Advisor's folder. model: The model folder in it. box: The one of the box."""
        self._root = root
        self._model = model
        self._box = box  # Windows only: every profile shares it

    def lines(self) -> list[str]:
        """One line for each folder with something in it."""
        inside = [
            f"{self._model.name}/{name}" for name in self._names(self._model) if self._own(name)
        ]
        gate = Path.home() / GATE_REL
        found = [
            (self._root, sorted([*self._names(self._root), *inside])),
            (self._box, self._names(self._box) if self._box else []),
            (gate.parent, [gate.name] if self._box and gate.is_file() else []),
        ]
        return [
            STAYS.format(folder=folder, names=", ".join(self._told(folder, name) for name in names))
            for folder, names in found
            if folder and names
        ]

    @staticmethod
    def _own(name: str) -> bool:
        return name.startswith(PRIVATE.removesuffix("private"))

    def _told(self, folder: Path, name: str) -> str:
        why = WHY.get(name, "")
        if self._own(Path(name).name) and not self._names(folder / name):
            why = EMPTY
        return f"{name} ({why})" if why else name

    @staticmethod
    def _names(folder: Path) -> list[str]:
        try:
            return sorted(path.name for path in folder.iterdir())
        except OSError:  # not there, or this account may not list it
            return []
