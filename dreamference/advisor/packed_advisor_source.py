"""A local ModelSource for the Windows pair's offline pack."""

import hashlib
import json
import math
from collections.abc import Iterable
from pathlib import Path
from typing import Final

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.windows_pair_storage import (
    BLOCK_SCALE_DTYPE,
    SCALE_NAMES,
    WindowsPairStorage,
)

FORMAT: Final = "ragon-advisor-nvfp4-i8-v2"
MANIFEST: Final = "manifest.json"


class PackedAdvisorSource:
    """Supply stage-specific files to ModelStore, which verifies the pinned manifest and file hashes."""

    def __init__(self, directory: Path) -> None:
        """Point at a completed pack."""
        self.directory = directory

    @staticmethod
    def index_name(half: int) -> str:
        """The file that describes one half's tensors."""
        return f"stage-{half}.index.json"

    @staticmethod
    def json_object(path: Path) -> dict:
        """The JSON object in a file.

        Raises:
            ValueError: The file holds something else; the message names it.
        """
        try:
            data = json.loads(path.read_bytes())
        except ValueError as error:
            raise ValueError(f"{path.name} is not valid JSON: {error}") from error
        if not isinstance(data, dict):
            raise ValueError(f"{path.name} must hold a JSON object")
        return data

    def _document(self, name: str) -> dict:
        data = self.json_object(self.directory / name)
        if data.get("format") != FORMAT:
            raise ValueError(f"unrecognized Windows advisor pack format: {name}")
        return data

    def _entry(self, listed: dict) -> ManifestEntry:
        """One listed file; a pack made before the listing had sizes gives the size on the disk."""
        path = self.directory / listed["name"]
        if not listed.get("size") and path.is_file():
            listed = {**listed, "size": path.stat().st_size}
        return ManifestEntry(**listed)

    def manifest(self) -> list[ManifestEntry]:
        """The files of the pack with their hashes and stages.

        The manifest itself is one of them and goes to both boxes: the engine reads it beside the
        shards to find its own and to agree on the model with the other box.
        """
        entries = [self._entry(entry) for entry in self._document(MANIFEST)["files"]]
        listing = (self.directory / MANIFEST).read_bytes()
        digest = hashlib.sha256(listing).hexdigest()
        return [*entries, ManifestEntry(MANIFEST, digest, size=len(listing))]

    def open(self, name: str) -> Iterable[bytes]:
        """Stream a single packed file."""
        path = (self.directory / name).resolve()
        if path.parent != self.directory.resolve():
            raise ValueError("expected a file in the advisor pack")
        with path.open("rb") as stream:
            yield from iter(lambda: stream.read(1 << 20), b"")

    def check(self, half: int) -> None:
        """Compare one half's shards with its index.

        Raises:
            ValueError: A tensor differs from the index, a value tensor and its scales do not
                belong together, or a scale is not finite and positive.
        """
        tensors = self._document(self.index_name(half))["tensors"]
        scales = self._scales(tensors)
        found: set[str] = set()
        for file in sorted({tensor["file"] for tensor in tensors.values()}):
            found |= self._check_shard(file, tensors, scales)
        if found != set(tensors):
            raise ValueError("the stage index names a tensor that no shard holds")

    @staticmethod
    def _scales(tensors: dict[str, dict]) -> set[str]:
        """The names of all scales, once each value tensor has exactly the scales it needs."""
        scales: set[str] = set()
        for name, tensor in tensors.items():
            needed = WindowsPairStorage.scales(name, tensor["dtype"], tensor["shape"])
            if tensor.get("scales", []) != list(needed):
                raise ValueError(f"the stage index names the wrong scales: {name}")
            for scale, (dtype, shape) in needed.items():
                if scale not in tensors:
                    raise ValueError(f"missing scale: {scale}")
                found = tensors[scale]
                if (found["dtype"], found["shape"]) != (dtype, shape):
                    raise ValueError(f"malformed scale: {scale} is not {dtype} {shape}")
            scales |= needed.keys()
        for name, tensor in tensors.items():
            if name not in scales and (
                tensor["dtype"] == BLOCK_SCALE_DTYPE or name.endswith(SCALE_NAMES)
            ):
                raise ValueError(f"a scale without its values: {name}")
        return scales

    def _check_shard(self, file: str, tensors: dict[str, dict], scales: set[str]) -> set[str]:
        from safetensors import safe_open

        with safe_open(self.directory / file, framework="pt", device="cpu") as shard:
            names = set(shard.keys())
            for name in names:
                part, expected = shard.get_slice(name), tensors.get(name, {})
                actual = (file, part.get_dtype(), part.get_shape())
                if actual != tuple(expected.get(key) for key in ("file", "dtype", "shape")):
                    raise ValueError(f"the stage index does not match the shard: {name}")
            for name in names & scales:
                low, high = shard.get_tensor(name).float().aminmax()
                if not (low > 0 and math.isfinite(high)):
                    raise ValueError(f"malformed scale: {name}")
        return names
