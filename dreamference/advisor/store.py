"""The own-half model store: hash-verified fetch from an injected source (rulings 41, 42, 93, 94)."""

import hashlib
import os
import shutil
from collections.abc import Iterable
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol


class ModelHashError(Exception):
    """A fetched file does not match its manifest hash."""


@dataclass(frozen=True)
class ManifestEntry:
    """One model file: its relative name, SHA-256 and the half that needs it (None: both)."""

    name: str
    sha256: str
    half: int | None = None


class ModelSource(Protocol):
    """Where the model comes from; the product's is Hugging Face, tests inject their own."""

    def manifest(self) -> list[ManifestEntry]:
        """Every file of the model with its hash."""

    def open(self, name: str) -> Iterable[bytes]:
        """The file's bytes in chunks."""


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
        return fetched

    def present(self) -> bool:
        """True when any model file is stored."""
        return self.dir.is_dir() and any(p.is_file() for p in self.dir.rglob("*"))

    def size_bytes(self) -> int:
        """Bytes stored."""
        return sum(p.stat().st_size for p in self.dir.rglob("*") if p.is_file())

    def purge(self) -> None:
        """Deletes the stored model."""
        shutil.rmtree(self.dir, ignore_errors=True)
