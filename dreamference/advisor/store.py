"""The own-half model store: hash-verified fetch from an injected source (rulings 41, 42, 93, 94)."""

import hashlib
import os
import re
import shutil
import tempfile
from pathlib import Path

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.model_source import ModelSource


class ModelStore:
    """Holds only this box's half under `<root>/model`."""

    def __init__(self, root: Path, trusted_manifest_digest: str) -> None:
        """Points at `<root>/model`.

        `trusted_manifest_digest` is the manifest's [`manifest_digest`] taken from an authenticated
        release record (`release_manifest.py`, bound to an immutable checkpoint commit), never from
        the source that supplies the bytes (AD1 F6). It is required: there is no unchecked mode.

        Raises:
            ValueError: The digest is not 64 lowercase hex digits (None and "" included).
        """
        if not isinstance(trusted_manifest_digest, str) or not re.fullmatch(
            r"[0-9a-f]{64}", trusted_manifest_digest
        ):
            raise ValueError("a model store needs the release's manifest digest (64 hex digits)")
        self.dir = root / "model"
        self.trusted_manifest_digest = trusted_manifest_digest

    @staticmethod
    def manifest_digest(entries: list[ManifestEntry]) -> str:
        """A canonical SHA-256 of a manifest: the sorted name, half and hash of every entry."""
        lines = sorted(f"{e.name}\t{e.half}\t{e.sha256}" for e in entries)
        return hashlib.sha256("\n".join(lines).encode("utf-8")).hexdigest()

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
        """The manifest entries this half needs; a manifest that is not the trusted one is refused."""
        entries = list(source.manifest())
        trusted = self.trusted_manifest_digest
        if self.manifest_digest(entries) != trusted:
            raise ModelHashError("the source's manifest is not the trusted release manifest")
        return [e for e in entries if e.half in (None, half)]

    def is_complete(self, source: ModelSource, half: int) -> bool:
        """True when every file of this half is here with its hash."""
        return all(
            (p := self._path(e)).is_file() and self._sha256(p) == e.sha256
            for e in self.wanted(source, half)
        )

    def _download(self, source: ModelSource, entry: ManifestEntry, path: Path) -> None:
        """Writes one file through a temporary name; a wrong hash keeps nothing."""
        path.parent.mkdir(parents=True, exist_ok=True)
        # An unpredictable, exclusively created, owner-only temporary file (AD1 F6).
        fd, name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".part", dir=path.parent)
        tmp = Path(name)
        digest = hashlib.sha256()
        try:
            with os.fdopen(fd, "wb") as out:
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
