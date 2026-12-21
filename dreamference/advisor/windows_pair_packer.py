"""Prepare the target stages as CPU-packed safetensors, without loading a model."""

import hashlib
import json
import re
import tempfile
from dataclasses import asdict
from pathlib import Path
from typing import TYPE_CHECKING, Final

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.store import ModelStore

if TYPE_CHECKING:
    import torch

TARGET_LAYER: Final = re.compile(r"model\.language_model\.layers\.(\d+)\.")
SCALE_SUFFIX: Final = ".ragon_row_scale"
FORMAT: Final = "ragon-advisor-i8-row-v1"
EMBEDDING: Final = "model.language_model.embed_tokens.weight"
CUT: Final = 24
TARGET_LAYERS: Final = 45
MATRIX_RANK: Final = 2
SHARD_BYTES: Final = 64 << 20


class WindowsPairPacker:
    """Convert rank-two BF16 to symmetric I8 plus a little-endian F32 scale per row."""

    @staticmethod
    def _half(name: str) -> int | None:
        if name == EMBEDDING:
            return 0
        if name in {"model.language_model.norm.weight", "lm_head.weight"}:
            return 1
        if name.startswith("model.visual."):
            return None
        match = TARGET_LAYER.match(name)
        if match:
            layer = int(match[1])
            if layer < TARGET_LAYERS:
                return int(layer >= CUT)
            if layer == TARGET_LAYERS:
                return None
        raise ValueError(f"unrecognized advisor tensor: {name}")

    @staticmethod
    def _quantize(matrix: "torch.Tensor") -> tuple["torch.Tensor", "torch.Tensor"]:
        """Round to nearest even; reconstruction error is at most half the stored row scale."""
        import torch

        rows, cols = matrix.shape
        if not rows or not cols:
            raise ValueError("empty BF16 matrix")
        values = torch.empty((rows, cols), dtype=torch.int8, device="cpu")
        scales = torch.empty(rows, dtype=torch.float32, device="cpu")
        chunk = max(1, (1 << 20) // cols)
        for start in range(0, rows, chunk):
            tile = matrix[start : start + chunk].double()
            peak = tile.abs().amax(dim=1)
            if not torch.isfinite(peak).all():
                raise ValueError("nonfinite BF16 matrix")
            # A very small BF16 row can need a subnormal F32 scale.
            scale = torch.where(peak == 0, 1.0, (peak / 127).clamp_min(2.0**-149)).float()
            scales[start : start + chunk] = scale
            values[start : start + chunk] = (tile / scale[:, None]).round().clamp(-127, 127)
        return values, scales

    @staticmethod
    def _flush(
        folder: Path, half: int, tensors: dict[str, "torch.Tensor"], seq: int
    ) -> ManifestEntry:
        from safetensors.torch import save_file

        name = f"stage-{half}-{seq:05d}.safetensors"
        path = folder / name
        save_file(tensors, path, metadata={"format": FORMAT})
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        tensors.clear()
        return ManifestEntry(name, digest, half)

    @classmethod
    def _shard(
        cls, source: Path, folder: Path, entries: list[ManifestEntry], seen: set[str]
    ) -> None:
        import torch
        from safetensors import safe_open

        batches: list[dict[str, torch.Tensor]] = [{}, {}]
        sizes = [0, 0]
        with safe_open(source, framework="pt", device="cpu") as shard:
            for name in sorted(shard.keys()):
                half = cls._half(name)
                if half is None:
                    continue
                if name in seen or name.endswith(SCALE_SUFFIX):
                    raise ValueError(f"duplicate or reserved tensor name: {name}")
                seen.add(name)
                tensor = shard.get_tensor(name)
                packed = {name: tensor}
                if tensor.dtype == torch.bfloat16 and tensor.ndim == MATRIX_RANK:
                    packed[name], packed[name + SCALE_SUFFIX] = cls._quantize(tensor)
                size = sum(t.numel() * t.element_size() for t in packed.values())
                batch = batches[half]
                if batch and sizes[half] + size > SHARD_BYTES:
                    entries.append(cls._flush(folder, half, batch, len(entries)))
                    sizes[half] = 0
                batch.update(packed)
                sizes[half] += size
        for half, batch in enumerate(batches):
            if batch:
                entries.append(cls._flush(folder, half, batch, len(entries)))

    @classmethod
    def _sources(cls, source: Path) -> tuple[list[Path], set[str] | None]:
        shards = sorted(source.glob("*.safetensors"))
        index = source / "model.safetensors.index.json"
        if not index.exists():
            return shards, None
        weights = json.loads(index.read_bytes()).get("weight_map")
        if not isinstance(weights, dict) or set(weights.values()) != {p.name for p in shards}:
            raise ValueError("the checkpoint shards do not match the index")
        return shards, {name for name in weights if cls._half(name) is not None}

    @classmethod
    def pack(cls, source: Path, destination: Path) -> str:
        """Write a new directory of half-specific shards and return the ModelStore manifest digest."""
        if destination.exists():
            raise FileExistsError(destination)
        sources, indexed_targets = cls._sources(source)
        entries: list[ManifestEntry] = []
        seen: set[str] = set()
        with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
            folder = Path(tmp) / "pack"
            folder.mkdir()
            for shard in sources:
                cls._shard(shard, folder, entries, seen)
            if indexed_targets is not None and seen != indexed_targets:
                raise ValueError("the target tensors do not match the checkpoint index")
            if not entries:
                raise ValueError("no target tensors in the source shards")
            manifest = {"format": FORMAT, "files": [asdict(entry) for entry in entries]}
            (folder / "manifest.json").write_bytes(json.dumps(manifest, sort_keys=True).encode())
            folder.rename(destination)
        return ModelStore.manifest_digest(entries)
