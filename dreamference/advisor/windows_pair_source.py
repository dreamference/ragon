"""Makes a Windows box's packed half on the box, one file of the published checkpoint at a time."""

import importlib
import re
from bisect import bisect_right
from collections.abc import Callable, Iterable
from dataclasses import replace
from pathlib import Path
from typing import Final

from dreamference.advisor.making_source import MakingSource
from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.model_source import ModelSource
from dreamference.advisor.packed_advisor_source import MANIFEST, PackedAdvisorSource
from dreamference.advisor.store import WEIGHTS, ModelStore
from dreamference.advisor.windows_pair_packer import WindowsPairPacker
from dreamference.advisor.windows_pair_pins import WindowsPairPins

CHECKPOINT: Final = "checkpoint"
SHARDS: Final = Path(CHECKPOINT) / "model"
CHUNK: Final = 1 << 20
CANNOT_PACK: Final = (
    "no packed half is published, and this computer cannot make its own: PyTorch does not load "
    "({error}). Repair the Ragon installation, then run the setup again"
)
_PACKED: Final = re.compile(r"stage-([01])-(\d{5})\.safetensors")


class WindowsPairSource(MakingSource):
    """A source whose weight files are packed when they are asked for.

    The packed halves are published nowhere. The checkpoint (204 GB) and a half (89 GB) need not lie
    on the disk together: each checkpoint file is fetched with its pinned hash, packed and deleted
    before the next. ModelStore compares every packed file with the pinned manifest, so a computer
    whose arithmetic differs is refused at its first file, and a setup that was cut off goes on
    behind the last file that was finished.
    """

    def __init__(
        self,
        root: Path,
        checkpoint: ModelSource,
        pins: WindowsPairPins | None = None,
        say: Callable[[str], None] = print,
    ) -> None:
        """Binds the source.

        Args:
            root: The advisor directory.
            checkpoint: Where the published checkpoint comes from.
            pins: What the build pins; the release's when None.
            say: Gets a line for each checkpoint file.
        """
        self._pins = pins or WindowsPairPins.release()
        self._checkpoint = checkpoint
        self._say = say
        self._model = ModelStore(root).dir
        self._store = ModelStore(root, self._pins.checkpoint_sha256)
        self._files: list[ManifestEntry] = []
        self._position = -1
        self._batches: list[tuple[int, list[str]]] = []

    def manifest(self) -> list[ManifestEntry]:
        """The files of both packed halves and what goes with them; asks nobody."""
        return self._pins.entries()

    def check(self, missing: list[ManifestEntry]) -> None:
        """Loads what packing needs: without it, a checkpoint file of up to 9 GB is for nothing."""
        made = {PackedAdvisorSource.index_name(half) for half in (0, 1)}
        if not any(_PACKED.fullmatch(entry.name) or entry.name in made for entry in missing):
            return
        try:
            for module in ("torch", "safetensors.torch"):
                importlib.import_module(module)
        except (ImportError, OSError) as error:  # OSError: Windows could not load one of its DLLs
            raise RuntimeError(CANNOT_PACK.format(error=error)) from error

    def scratch(self, missing: list[ManifestEntry]) -> int:
        """The bytes that making `missing` needs beside them: one checkpoint file.

        What a setup that was cut off left of one is on the disk already, and `_take` uses or
        deletes it before it downloads another.
        """
        if not any(_PACKED.fullmatch(entry.name) for entry in missing):
            return 0
        held = sum(p.stat().st_size for p in (self._model / SHARDS).glob(WEIGHTS) if p.is_file())
        return max(0, self._pins.largest_file - held)

    def open(self, name: str) -> Iterable[bytes]:
        """The bytes of one file. ModelStore asks in the manifest's order, so an index comes last."""
        if Path(name).parent == SHARDS:
            return self._checkpoint.open(Path(name).name)
        found = _PACKED.fullmatch(name)
        if found:
            data = self._packed(int(found[1]), int(found[2]))
            return (data[at : at + CHUNK] for at in range(0, len(data), CHUNK))
        if name == MANIFEST:
            return [self._pins.manifest]
        for half in (0, 1):
            if name == PackedAdvisorSource.index_name(half):
                return [WindowsPairPacker.index(self._model, half, self._weights(half))]
        return self._checkpoint.open(name)

    def finish(self) -> None:
        """Deletes the last checkpoint file; a setup that was cut off keeps it for the next one."""
        self._position = -1
        if (self._model / SHARDS).exists():
            self._store.checkpoint(self, SHARDS, self._checkpoint_files(), None)

    def _weights(self, half: int) -> list[str]:
        return [e.name for e in self.manifest() if e.half == half and _PACKED.fullmatch(e.name)]

    def _packed(self, half: int, number: int) -> bytes:
        """Packs one file. Nothing of the checkpoint file stays open: Windows could not delete it."""
        first = self._pins.first_files
        position = bisect_right(first, number) - 1
        shard = self._take(position)
        if position != self._position:
            self._batches, self._position = WindowsPairPacker.batches(shard), position
        found, names = self._batches[number - first[position]]
        if found != half:
            raise RuntimeError(f"the checkpoint's {shard.name} does not make this pack")
        return WindowsPairPacker.encode(shard, names)[0]

    def _checkpoint_files(self) -> list[ManifestEntry]:
        """The pinned checkpoint weights, named relative to the model folder."""
        if not self._files:
            entries = self._store.authentic(self._checkpoint)
            weights = (entry for entry in entries if Path(entry.name).match(WEIGHTS))
            self._files = [
                replace(entry, name=(SHARDS / entry.name).as_posix())
                for entry in sorted(weights, key=lambda entry: entry.name)
            ]
        return self._files

    def _take(self, position: int) -> Path:
        """The checkpoint file at `position`, fetched unless it is here; no other one stays."""
        entry = self._checkpoint_files()[position]
        path = self._store.dir / entry.name
        if position != self._position:
            count = len(self._files)
            self._say(f"Checkpoint file {position + 1} of {count}: downloading and packing it.")
            self._store.checkpoint(self, SHARDS, self._files, entry)
        return path
