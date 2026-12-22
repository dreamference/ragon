"""A local ModelSource for the Windows pair's offline pack."""

import json
import math
from collections.abc import Iterable
from pathlib import Path
from typing import Final

from dreamference.advisor.manifest_entry import ManifestEntry

FORMAT: Final = "ragon-advisor-nvfp4-i8-v2"


class PackedAdvisorSource:
    """Supply stage-specific files to ModelStore, which verifies the pinned manifest and file hashes."""

    def __init__(self, directory: Path) -> None:
        """Point at a completed pack."""
        self.directory = directory

    @staticmethod
    def index_name(half: int) -> str:
        """The file that describes one half's tensors."""
        return f"stage-{half}.index.json"

    def _document(self, name: str) -> dict:
        data = json.loads((self.directory / name).read_bytes())
        if data["format"] != FORMAT:
            raise ValueError("unrecognized Windows advisor pack format")
        return data

    def manifest(self) -> list[ManifestEntry]:
        """Read the file hashes and stage assignments from the pack."""
        return [ManifestEntry(**entry) for entry in self._document("manifest.json")["files"]]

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
            ValueError: A tensor differs from the index, or a scale is not finite and positive.
        """
        tensors = self._document(self.index_name(half))["tensors"]
        scales = {scale for tensor in tensors.values() for scale in tensor.get("scales", ())}
        if not scales <= tensors.keys():
            raise ValueError("the stage index names a scale it does not describe")
        found: set[str] = set()
        for file in sorted({tensor["file"] for tensor in tensors.values()}):
            found |= self._check_shard(file, tensors, scales)
        if found != set(tensors):
            raise ValueError("the stage index names a tensor that no shard holds")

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
