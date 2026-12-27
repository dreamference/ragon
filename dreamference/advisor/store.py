"""The model store: hash-verified fetch from an injected source (rulings 41, 42, 93, 94)."""

import contextlib
import hashlib
import os
import shutil
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from itertools import pairwise
from pathlib import Path
from typing import Final

from dreamference.advisor import known_folder, windows_entry
from dreamference.advisor.known_folder import KEPT, KnownFolder, Mark, mark
from dreamference.advisor.making_source import MakingSource
from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.model_changed_error import CHANGED, ModelChangedError
from dreamference.advisor.model_hash_error import ModelHashError
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.named_error import naming
from dreamference.advisor.not_the_record_error import NotTheRecordError
from dreamference.advisor.own_file import OwnFile
from dreamference.advisor.purge_record import PurgeRecord

GB: Final[float] = 1e9
WEIGHTS: Final[str] = "*.safetensors"
__all__ = ["CHANGED", "ModelStore"]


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
        self._verified: dict[str, Mark] = {}  # each file, by its manifest name, as it was hashed
        self._damaged: dict[str, Mark] = {}  # the same of each file whose hash was wrong
        self._watching = False
        self.used = False  # whether a `fetch` began, which may leave something in `root`
        self._record = PurgeRecord(root)
        self._seen: bytes | None = None  # the record of the purges as this setup began
        self._folder: KnownFolder | None = None  # `dir` as this setup found or made it
        self._within: list[KnownFolder] = []  # from the folder of the current download up to `dir`
        self._say: Callable[[str], None] = lambda line: None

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
    def _sha256(path: Path) -> tuple[str, Mark]:
        """The hash of a file, and how the very file that was read was when the reading began."""
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            read = mark(os.fstat(handle.fileno()))
            for chunk in iter(lambda: handle.read(1 << 20), b""):
                digest.update(chunk)
        return digest.hexdigest(), read

    def wanted(self, source: ModelSource, half: int) -> list[ManifestEntry]:
        """The manifest entries this half needs."""
        return [e for e in self.authentic(source) if e.half in (None, half)]

    def _verify(self, entry: ManifestEntry) -> bool:
        """Whether the file is here with its hash; remembers how it was, not that it may go."""
        path = self._path(entry)
        if not path.is_file():
            return False
        digest, read = self._sha256(path)
        self._go_on()
        whole = digest == entry.sha256
        (self._verified if whole else self._damaged)[entry.name] = read
        return whole

    def is_complete(self, source: ModelSource, half: int) -> bool:
        """True when every file of this half is here with its hash."""
        return all(self._verify(entry) for entry in self.wanted(source, half))

    def intact(self) -> bool:
        """Whether every file the last `fetch` verified is still that very file, in that folder.

        The fetch takes hours and holds no lock, so a purge can run beside it. This reads no
        contents, so it is cheap enough to ask under the lock, just before the start.
        """
        if self._folder and not self._folder.same():
            return False
        try:
            return all(
                mark((self.dir / name).stat()) == read for name, read in self._verified.items()
            )
        except OSError:
            return False

    def require_intact(self) -> None:
        """Asks `intact` once more, at a step that would use the files.

        Raises:
            ModelChangedError: They are not the verified ones any more.
        """
        if not self.intact():
            raise ModelChangedError(self.dir)

    def _hold(self, path: Path, holds: contextlib.ExitStack) -> os.stat_result:
        """Keeps the folder `path` and its verified files where they are, where a system can."""
        if known_folder.PINS:
            return path.stat()
        status = holds.enter_context(windows_entry.held(path))
        for name in self._verified:
            holds.enter_context(windows_entry.held(path / name))
        return status

    @contextmanager
    def held(self) -> Iterator[Path]:
        """The path of the verified folder itself, for steps that give it to an account or load it.

        It has no link in it. Before the body ends Windows lets nobody put another folder there, nor
        another file in place of a verified one.

        Raises:
            ModelChangedError: The model is not the verified one any more.
            OSError: The system refuses.
        """
        with contextlib.ExitStack() as holds:
            try:
                path = self.dir.resolve(strict=True)
                status = self._hold(path, holds)
            except FileNotFoundError as error:
                raise ModelChangedError(self.dir) from error
            if self._folder is None or (status.st_dev, status.st_ino) != self._folder.numbers:
                raise ModelChangedError(self.dir)
            self.require_intact()
            yield path

    @contextmanager
    def _watched(self) -> Iterator[None]:
        """Ends its body when a purge, by any program, runs beside it, and then leaves no file of it.

        The two share no lock. A purge adds to its record before it reads the model folder, and the
        body compares the record with what it was. So a file stored before that is seen by the purge,
        and one stored after it is noticed and deleted here (`KnownFolder` has the rule). Neither
        side has to delete a file to tell the other. The record lies beside the model folder, which
        may be read-only or a link to a folder with files of others.

        Raises:
            ModelChangedError: The model was purged meanwhile.
        """
        self.used = True
        self._root.mkdir(parents=True, exist_ok=True, mode=0o700)
        try:
            self._seen = self._record.read()  # a file that is not the record ends the setup here
        except FileNotFoundError:  # no purge ran yet
            self._seen = None
        self._watching = True
        self._folder, self._within = None, []
        try:
            self._folder = KnownFolder(self.dir) if self.dir.is_dir() else None
            yield
        except BaseException as error:
            purged = False
            with suppress(OSError):  # the first error counts
                purged = self._purged()
            if purged and isinstance(error, Exception):
                raise ModelChangedError(self.dir) from error
            raise
        else:
            if self._purged():
                raise ModelChangedError(self.dir)
        finally:
            self._watching = False
            for folder in (self._folder, *self._within):
                if folder:
                    self._close(folder)

    def _purges(self) -> bytes | None:
        """The record of the purges; None when it is gone or another file has its name.

        Raises:
            OSError: It cannot be read, so nobody knows whether a purge ran.
        """
        try:
            return self._record.read()
        except (FileNotFoundError, NotTheRecordError):
            return None

    def announce_purge(self) -> None:
        """Tells every setup that is fetching that a purge begins. Nothing is deleted before that.

        Raises:
            OSError: That is impossible, so a setup could go on and use what the purge leaves.
        """
        if self._root.is_dir():  # else no setup fetches: it makes the folder first
            self._record.add()

    def _go_on(self) -> None:
        if self._watching and (
            self._purges() != self._seen or (self._folder and not self._folder.same())
        ):
            raise ModelChangedError(self.dir)

    def _close(self, folder: KnownFolder) -> None:
        folder.close()
        self._tell(folder.problems)

    def _tell(self, problems: list[str]) -> None:
        for problem in dict.fromkeys(problems):
            self._say(problem)
        problems.clear()

    def _purged(self) -> bool:
        """Whether a purge ran; it then deletes the folders of the last download while they are empty.

        The file that the purge may have missed is gone by then (`KnownFolder.named`). A purge
        deletes nothing behind a link, nor does this. Whatever else is left the purge itself reports.
        """
        if self._purges() == self._seen:
            return False
        folder = self._folder
        if folder is None:
            return True
        if not folder.same():
            if folder.linked or os.path.lexists(self.dir):
                self._say(KEPT.format(folder=self.dir))
        elif not folder.linked:
            for inner, outer in pairwise(self._within):
                outer.delete_folder(inner)
            if self._within:
                top = self._within[-1]
                with suppress(OSError):
                    parent = KnownFolder(top.path.parent)
                    parent.delete_folder(top)
                    self._close(parent)
        return True

    def _enter(self, parent: Path) -> KnownFolder:
        """Makes the folder of a download, inside the model folder that this setup knows."""
        self._go_on()
        for known in self._within:
            self._close(known)
        self._within = []
        top = self.dir.resolve()
        if not parent.is_relative_to(top):  # `dir` leads elsewhere since `parent` was looked up
            raise ModelChangedError(self.dir)
        top.mkdir(parents=True, exist_ok=True)
        self._within = [KnownFolder(top)]
        self._folder = self._folder or KnownFolder(self.dir)
        self._go_on()
        if self._within[0].numbers != self._folder.numbers:
            raise ModelChangedError(self.dir)
        for name in parent.relative_to(top).parts:
            self._within.insert(0, self._within[0].subfolder(name))
            if self._within[0].linked:
                raise ModelChangedError(self._within[0].path)
            self._go_on()
        return self._within[0]

    def _need_space(self, size: int, action: str) -> None:  # action: "download" or "make"
        folder = next(path for path in (self.dir, *self.dir.parents) if path.is_dir())
        free = shutil.disk_usage(folder).free
        if size > free:
            raise RuntimeError(
                f"{size / GB:.1f} GB are still to {action}, and the disk of {folder} "
                f"has {free / GB:.1f} GB free"
            )

    def checkpoint(
        self,
        source: ModelSource,
        directory: Path,
        entries: list[ManifestEntry],
        wanted: ManifestEntry | None,
    ) -> None:
        """Keeps only the requested pinned shard, or retires the last one when packing ends."""
        self._damaged = {}
        with self._watched():
            folder = self._enter(self.dir.resolve() / directory)
            self._retire_shards(folder, entries, wanted)
            if wanted is None:
                for inner, outer in pairwise(self._within):
                    outer.delete_folder(inner)
            elif not self._verify(wanted):
                self._download(source, wanted, folder.path / Path(wanted.name).name)

    def _retire_shards(
        self, folder: KnownFolder, entries: list[ManifestEntry], wanted: ManifestEntry | None
    ) -> None:
        """Checks a shard when resuming, or uses its recorded identity from this setup."""
        pins = {Path(entry.name).name: entry for entry in entries}
        for path in folder.path.iterdir():
            entry = pins.get(path.name)
            if entry is None or path.is_symlink() or not path.is_file():
                raise ModelChangedError(path)
            if entry == wanted:
                continue
            seen = self._verified.get(entry.name)
            if seen is None:
                if not self._verify(entry):
                    raise ModelChangedError(path)
                seen = self._verified[entry.name]
            folder.discard_verified(path.name, seen)
            del self._verified[entry.name]

    def _write(self, source: ModelSource, entry: ManifestEntry, own: OwnFile, path: Path) -> str:
        """Writes what the source sends, whose errors are not the file's; the hash of it all."""
        digest, out = hashlib.sha256(), own.writer()
        try:
            for chunk in source.open(entry.name):
                self._go_on()
                digest.update(chunk)
                with naming(path):
                    out.write(chunk)
        finally:
            with naming(path):
                out.close()
        return digest.hexdigest()

    def _download(self, source: ModelSource, entry: ManifestEntry, path: Path) -> None:
        """Writes one file through a temporary name; a wrong hash keeps nothing."""
        folder = self._enter(path.parent)
        with naming(path):
            own = folder.create(path.name)
        try:
            if self._write(source, entry, own, path) != entry.sha256:
                raise ModelHashError(f"hash mismatch for {entry.name}")
            # A purge beside this download: Windows leaves the open file and its folder, and the
            # file must not be added to what the purge could not delete (#3866). `_go_on` is asked
            # again once the file has its name: a purge that began before that may have missed it.
            self._go_on()
            self.require_intact()
            with folder.named(own, path.name, self._damaged.get(entry.name)):
                stored = folder.status(path.name)
                if (stored.st_dev, stored.st_ino) != own.numbers:
                    raise ModelChangedError(self.dir)
                self._go_on()
                self._verified[entry.name] = mark(stored)
        except (FileExistsError, FileNotFoundError) as error:  # another file has the name, or ours
            raise ModelChangedError(self.dir) from error
        finally:
            folder.discard(own)

    def fetch(
        self,
        source: ModelSource,
        half: int,
        say: Callable[[str], None] = lambda line: None,
        before: Callable[[], None] = lambda: None,
    ) -> list[str]:
        """Fetches each missing or damaged file of this half; a bad hash keeps nothing of it.

        Args:
            source (ModelSource): Where the files come from.
            half (int): This box's half.
            say (Callable): Gets the size of the model and of the download before it starts.
            before (Callable): Runs once before the first file is stored; its error ends the fetch.

        Returns:
            list[str]: The names fetched.

        Raises:
            RuntimeError: The disk has no room for the download (nothing was fetched), or the model
                was purged or files verified before were deleted meanwhile.
        """
        self._say = say
        with self._watched():
            return self._fetch(source, half, say, before)

    def _fetch(
        self,
        source: ModelSource,
        half: int,
        say: Callable[[str], None],
        before: Callable[[], None],
    ) -> list[str]:
        self._verified, self._damaged = {}, {}
        wanted = self.wanted(source, half)
        missing = [entry for entry in wanted if not self._verify(entry)]
        size = sum(entry.size for entry in missing)
        if missing:
            total = sum(entry.size for entry in wanted)
            action, scratch = "download", 0
            if isinstance(source, MakingSource):
                source.check(missing)
                action, scratch = "make", source.scratch(missing)
            say(f"The model takes {total / GB:.1f} GB on this box; {size / GB:.1f} GB to {action}.")
            self._need_space(size + scratch, action)
            before()
        for entry in missing:
            self.require_intact()
            self._download(source, entry, self._path(entry))
        if isinstance(source, MakingSource):
            self.require_intact()
            source.finish()
        return [entry.name for entry in missing]

    def inventory(self) -> dict[str, int]:
        """The name and the size of every file the last `fetch` verified, as they were hashed.

        It asks the disk nothing: the names are those of the manifest, whatever `dir` leads to now.
        """
        return {name: size for name, (_, _, size, _) in self._verified.items()}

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

    def purge(self, say: Callable[[str], None] = lambda line: None) -> bool:
        """Deletes the stored model, as far as the system lets it.

        Windows deletes no file that a program has open. One refusal does not stop the rest. A setup
        that is fetching stops, and deletes the file that it had open itself.

        Args:
            say: Gets what the user has to know of what stays.

        Returns:
            bool: True once nothing of it is left.

        Raises:
            OSError: A setup that is fetching cannot be told. Nothing was deleted.
        """
        self._say = say
        self.announce_purge()  # first: see `_watched`
        self._tell(self._record.notes)
        with suppress(FileNotFoundError):
            root = KnownFolder(self._root)
            try:
                root.purge_folder(self.dir.name)
            finally:
                self._close(root)
        return not os.path.lexists(self.dir)
