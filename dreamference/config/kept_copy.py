"""A file's earlier bytes kept beside its place, to put back when a change fails."""

import logging
import os
import shutil
import tempfile
from collections.abc import Iterable, Mapping
from pathlib import Path

LOG = logging.getLogger(__name__)


class KeptCopy:
    """Made before a change; putting it back is a rename, which a full disk allows.

    A copy whose put-back failed may be the only earlier content: do not `drop` it.
    """

    def __init__(self, path: Path, otherwise: bytes | None = None) -> None:
        """Keeps the file at `path`, or `otherwise` where there is none; nothing without both."""
        self._target = path.resolve()
        self._kept: Path | None = None
        self._there = self._target.is_file()
        data = self._target.read_bytes() if self._there else otherwise
        if data is None:
            return
        fd, name = tempfile.mkstemp(
            dir=self._target.parent, prefix=f".{self._target.name}.", suffix=".kept"
        )
        kept = Path(name)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            if self._there:
                shutil.copymode(self._target, kept)
        except BaseException:
            kept.unlink(missing_ok=True)
            raise
        self._kept = kept

    @classmethod
    def of(cls, wanted: Mapping[Path, bytes | None]) -> dict[Path, "KeptCopy"]:
        """A copy for each path (its bytes when there is no file), all made or none."""
        made: dict[Path, KeptCopy] = {}
        try:
            for path, otherwise in wanted.items():
                made[path] = cls(path, otherwise)
        except BaseException:
            cls.drop_all(made.values())
            raise
        return made

    @staticmethod
    def drop_all(copies: Iterable["KeptCopy"]) -> None:
        """Removes copies that are not needed."""
        for copy in copies:
            copy.drop()

    def put_back(self) -> bool:
        """Renames the copy over the file; False when there is no copy."""
        if self._kept is None:
            return False
        if not self._there and self._target.is_file():
            shutil.copymode(self._target, self._kept)  # no earlier mode: the written file's
        try:
            self._kept.replace(self._target)
        except OSError:
            LOG.warning(
                "%s was not put back; its earlier content is in %s", self._target, self._kept
            )
            raise
        self._kept = None
        return True

    def drop(self) -> None:
        """Removes a copy that is not needed; one that cannot be removed is logged and stays."""
        if self._kept is not None:
            try:
                self._kept.unlink(missing_ok=True)
            except OSError:
                LOG.warning("%s could not be removed", self._kept, exc_info=True)
            self._kept = None
