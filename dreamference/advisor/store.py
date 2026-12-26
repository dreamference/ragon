"""The model store: hash-verified fetch from an injected source (rulings 41, 42, 93, 94)."""

import hashlib
import os
import shutil
import tempfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from pathlib import Path
from typing import Final

from dreamference.advisor.making_source import MakingSource
from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.model_source import ModelSource
from dreamference.link_or_copy import is_link

GB: Final[float] = 1e9
WEIGHTS: Final[str] = "*.safetensors"
MARKER: Final[str] = ".setup-running."  # a file of the Advisor's folder while a setup fetches
CHANGED: Final[str] = (
    "the model files were deleted or changed while this setup ran; run the setup again"
)


class ModelStore:
    """Holds the files this box's stage needs under `<root>/model`.

    Files are fetched whole. A weight file with tensors of more stages goes to every box. In the pair's
    pinned release every weight file is one, so each box holds the whole model.
    """

    def __init__(self, root: Path, manifest_sha256: str | None = None) -> None:
        """Points at `<root>/model`; `manifest_sha256` is the manifest digest pinned in the build."""
        self._root = root
        self.dir = root / "model"
        self._trusted = manifest_sha256
        self._verified: dict[Path, tuple[int, int, int]] = {}  # each file as its hash was checked
        self._marker: Path | None = None
        self._last: tuple[Path, tuple[int, int, int]] | None = None  # the file read or stored last

    @staticmethod
    def manifest_digest(entries: list[ManifestEntry]) -> str:
        """The digest of a manifest: one `name sha256 half` line per file, sorted by name."""
        lines = sorted(f"{e.name}\t{e.sha256}\t{e.half}" for e in entries)
        return hashlib.sha256("\n".join(lines).encode("utf-8")).hexdigest()

    def authentic(self, source: ModelSource) -> list[ManifestEntry]:
        """The source's manifest, only when it equals the digest the build pinned.

        The hashes come from the same source as the bytes, so they prove transport integrity only;
        the pinned digest is what makes the manifest, and so the bytes, the release's own.
        """
        if self._trusted is None:  # nothing it could answer would be trusted, so it is not asked
            raise ModelHashError("the files of this model are not pinned in this build yet")
        entries = source.manifest()
        if self.manifest_digest(entries) != self._trusted:
            raise ModelHashError("the model manifest is not the one pinned in this build")
        return entries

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
        return [e for e in self.authentic(source) if e.half in (None, half)]

    @staticmethod
    def _mark(path: Path) -> tuple[int, int, int]:
        """What changes when a file is replaced or rewritten."""
        stat = path.stat()
        return stat.st_ino, stat.st_size, stat.st_mtime_ns

    def _verify(self, entry: ManifestEntry) -> bool:
        """Whether the file is here with its hash; remembers it as it was read."""
        path = self._path(entry)
        if not path.is_file():
            return False
        mark = self._mark(path)
        self._last = path, mark
        whole = self._sha256(path) == entry.sha256
        self._go_on()
        if not whole:
            return False
        self._verified[path] = mark
        return True

    def is_complete(self, source: ModelSource, half: int) -> bool:
        """True when every file of this half is here with its hash."""
        return all(self._verify(entry) for entry in self.wanted(source, half))

    def intact(self) -> bool:
        """Whether every file the last `fetch` verified is still that very file.

        The fetch takes hours and holds no lock, so a purge can run beside it. This reads no
        contents, so it is cheap enough to ask under the lock, just before the start.
        """
        try:
            return all(self._mark(path) == mark for path, mark in self._verified.items())
        except OSError:
            return False

    @contextmanager
    def _watched(self) -> Iterator[None]:
        """Ends its body when a purge, by any program, runs beside it, and then leaves no file of it.

        The two share no lock. The marker is a closed file, which every system deletes, and a purge
        deletes it before it reads the model folder. So a file stored before that is seen by the
        purge, and one stored after it finds no marker and is deleted here. It lies beside the model
        folder, which may be read-only or a link to a folder with files of others.

        Raises:
            RuntimeError: The model was purged meanwhile.
        """
        self._root.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd, name = tempfile.mkstemp(prefix=MARKER, suffix=".tmp", dir=self._root)
        os.close(fd)
        self._marker, self._last = Path(name), None
        try:
            yield
        except BaseException as error:
            if self._purged() and isinstance(error, Exception):
                raise RuntimeError(CHANGED) from error
            raise
        if self._purged():
            raise RuntimeError(CHANGED)

    def _go_on(self) -> None:
        if self._marker is not None and not self._marker.exists():
            raise RuntimeError(CHANGED)

    def _purged(self) -> bool:
        """Ends the watch; after a purge it deletes what this program held open, and says True.

        Another setup may have begun since, so that is the one file that is still the same, and
        folders only while they are empty. A purge deletes nothing behind a link, nor does this.
        """
        assert self._marker is not None
        marker, self._marker = self._marker, None
        try:
            marker.unlink()
        except FileNotFoundError:
            pass
        else:
            return False
        if is_link(self.dir):
            return True
        with suppress(OSError):
            if self._last and self._mark(self._last[0]) == self._last[1]:
                self._last[0].unlink()
        folders = [self.dir]
        with suppress(OSError):  # the purge may still be deleting them
            folders += [path for path in self.dir.rglob("*") if path.is_dir()]
        for folder in sorted(folders, reverse=True):
            with suppress(OSError):
                folder.rmdir()
        return True

    def _need_space(self, size: int) -> None:
        folder = next(path for path in (self.dir, *self.dir.parents) if path.is_dir())
        free = shutil.disk_usage(folder).free
        if size > free:
            raise RuntimeError(
                f"{size / GB:.1f} GB are still to {action}, and the disk of {folder} "
                f"has {free / GB:.1f} GB free"
            )

    def obtain(self, source: ModelSource, entry: ManifestEntry) -> None:
        """Fetches one file of an authentic manifest unless it is here with its hash."""
        if not self._verify(entry):
            self._download(source, entry, self._path(entry))

    def _download(self, source: ModelSource, entry: ManifestEntry, path: Path) -> None:
        """Writes one file through a temporary name; a wrong hash keeps nothing."""
        path.parent.mkdir(parents=True, exist_ok=True)
        # mkstemp: an unpredictable name, created exclusively with mode 0600 (never a planted link).
        fd, name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".part", dir=path.parent)
        tmp = Path(name)
        digest = hashlib.sha256()
        try:
            with os.fdopen(fd, "wb") as out:
                for chunk in source.open(entry.name):
                    self._go_on()
                    digest.update(chunk)
                    out.write(chunk)
            if digest.hexdigest() != entry.sha256:
                raise ModelHashError(f"hash mismatch for {entry.name}")
            # A purge beside this download: Windows leaves the open file and its folder, and the
            # file must not be added to what the purge could not delete (#3866). `_go_on` is asked
            # again once the file has its name: a purge that began before that may have missed it.
            if not self.intact():
                raise RuntimeError(CHANGED)
            mark = self._mark(tmp)
            tmp.replace(path)
            self._last = path, mark
            self._go_on()
            self._verified[path] = mark
        finally:
            tmp.unlink(missing_ok=True)

    def fetch(
        self, source: ModelSource, half: int, say: Callable[[str], None] = lambda line: None
    ) -> list[str]:
        """Fetches each missing or damaged file of this half; a bad hash keeps nothing of it.

        Args:
            source (ModelSource): Where the files come from.
            half (int): This box's half.
            say (Callable): Gets the size of the model and of the download before it starts.

        Returns:
            list[str]: The names fetched.

        Raises:
            RuntimeError: The disk has no room for the download (nothing was fetched), or the model
                was purged or files verified before were deleted meanwhile.
        """
        with self._watched():
            return self._fetch(source, half, say)

    def _fetch(self, source: ModelSource, half: int, say: Callable[[str], None]) -> list[str]:
        self._verified = {}
        wanted = self.wanted(source, half)
        missing = [entry for entry in wanted if not self._verify(entry)]
        size = sum(entry.size for entry in missing)
        if missing:
            total = sum(entry.size for entry in wanted)
            action, scratch = "download", 0
            if isinstance(source, MakingSource):
                action, scratch = "make", source.scratch(missing)
            say(f"The model takes {total / GB:.1f} GB on this box; {size / GB:.1f} GB to {action}.")
            self._need_space(size + scratch, action)
        for entry in missing:
            if not self.intact():
                raise RuntimeError(CHANGED)
            self._download(source, entry, self._path(entry))
        if isinstance(source, MakingSource):
            source.finish()
        return [entry.name for entry in missing]

    def inventory(self) -> dict[str, int]:
        """The name and the size of every file the last `fetch` verified, as they were hashed."""
        root = self.dir.resolve()
        return {
            path.relative_to(root).as_posix(): size for path, (_, size, _) in self._verified.items()
        }

    def foreign(self, files: dict[str, int]) -> list[str]:
        """The weight files here that the inventory `files` does not list.

        The engine counts every weight file in the folder into the model's identity, so one more
        makes it another model.
        """
        return sorted(path.name for path in self.dir.glob(WEIGHTS) if path.name not in files)

    def holds(self, files: dict[str, int]) -> bool:
        """Whether every file of the inventory `files` is here with its size, and no foreign one.

        It reads no contents: 44 files take well under a millisecond.
        """
        try:
            return (
                bool(files)
                and all((self.dir / name).stat().st_size == size for name, size in files.items())
                and not self.foreign(files)
            )
        except OSError:
            return False

    def present(self) -> bool:
        """True when any model file is stored."""
        return self.dir.is_dir() and any(p.is_file() for p in self.dir.rglob("*"))

    def size_bytes(self) -> int:
        """Bytes stored."""
        return sum(p.stat().st_size for p in self.dir.rglob("*") if p.is_file())

    def purge(self) -> bool:
        """Deletes the stored model, as far as the system lets it.

        Windows deletes no file that a program has open. One refusal does not stop the rest. A setup
        that is fetching stops, and deletes the file that it had open itself.

        Returns:
            bool: True once nothing of it is left.
        """
        for marker in self._root.glob(f"{MARKER}*"):  # first: see `_watched`
            with suppress(OSError):
                marker.unlink()
        shutil.rmtree(self.dir, ignore_errors=True)
        return not os.path.lexists(self.dir)
