"""The own-half model store: hash-verified fetch from an injected source (rulings 41, 42, 93, 94)."""

import hashlib
import os
import shutil
from pathlib import Path

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.model_source import ModelSource


class ModelStore:
    """Holds only this box's half under `<root>/model`."""

    def __init__(self, root: Path) -> None:
        """Points at `<root>/model`."""
        self.dir = root / "model"

    def _path(self, entry: ManifestEntry) -> Path:
        path = (self.dir / entry.name).resolve()
        if not path.is_relative_to(self.dir.resolve()):
            raise ModelHashError(f"unsafe file name {entry.name!r}")
        return path

    @staticmethod
    def _sha256(path: Path) -> str:
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1 << 20), b""):
                digest.update(chunk)
        return digest.hexdigest()

    def wanted(self, source: ModelSource, half: int) -> list[ManifestEntry]:
        """The manifest entries this half needs."""
        return [e for e in source.manifest() if e.half in (None, half)]

    def is_complete(self, source: ModelSource, half: int) -> bool:
        """True when every file of this half is here with its hash."""
        return all(
            (p := self._path(e)).is_file() and self._sha256(p) == e.sha256
            for e in self.wanted(source, half)
        )

    def _download(self, source: ModelSource, entry: ManifestEntry, path: Path) -> None:
        """Writes one file through a temporary name; a wrong hash keeps nothing."""
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_name(f".{path.name}.{os.getpid()}.part")
        digest = hashlib.sha256()
        try:
            with tmp.open("wb") as out:
                for chunk in source.open(entry.name):
                    digest.update(chunk)
                    out.write(chunk)
            if digest.hexdigest() != entry.sha256:
                raise ModelHashError(f"hash mismatch for {entry.name}")
            tmp.replace(path)
        finally:
            tmp.unlink(missing_ok=True)

    def fetch(self, source: ModelSource, half: int) -> list[str]:
        """Fetches each missing or damaged file of this half; a bad hash keeps nothing of it.

        Returns:
            list[str]: The names fetched.
        """
        fetched: list[str] = []
        for entry in self.wanted(source, half):
            path = self._path(entry)
            if path.is_file() and self._sha256(path) == entry.sha256:
                continue
            self._download(source, entry, path)
            fetched.append(entry.name)
        self._prune(source, half)
        return fetched

    def _prune(self, source: ModelSource, half: int) -> None:
        """Deletes stored files that this half does not need (the other half's weights)."""
        keep = {self._path(e) for e in self.wanted(source, half)}
        if not self.dir.is_dir():
            return
        for path in sorted(self.dir.rglob("*"), reverse=True):
            if path.is_file() and path.resolve() not in keep:
                path.unlink()
            elif path.is_dir() and not any(path.iterdir()):
                path.rmdir()

    def present(self) -> bool:
        """True when any model file is stored."""
        return self.dir.is_dir() and any(p.is_file() for p in self.dir.rglob("*"))

    def size_bytes(self) -> int:
        """Bytes stored."""
        return sum(p.stat().st_size for p in self.dir.rglob("*") if p.is_file())

    def purge(self) -> None:
        """Deletes the stored model; an absent directory is fine, any other error is raised."""
        try:
            shutil.rmtree(self.dir)
        except FileNotFoundError:
            pass
