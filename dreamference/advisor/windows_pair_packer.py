"""Prepare the target stages as CPU-packed safetensors, without loading a model."""

import hashlib
import json
import re
import shutil
import tempfile
from dataclasses import asdict
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.advisor.manifest_entry import ManifestEntry
from dreamference.advisor.packed_advisor_source import FORMAT, MANIFEST, PackedAdvisorSource
from dreamference.advisor.store import ModelStore
from dreamference.advisor.windows_pair_plan import CUT, LAYERS
from dreamference.advisor.windows_pair_storage import MATRIX_RANK, WindowsPairStorage

if TYPE_CHECKING:
    import torch

TARGET_LAYER: Final = re.compile(r"model\.language_model\.layers\.(\d+)\.")
EMBEDDING: Final = "model.language_model.embed_tokens.weight"
SHARD_BYTES: Final = 64 << 20
CONFIG: Final = "config.json"
GENERATION_CONFIG: Final = "generation_config.json"


class WindowsPairPacker:
    """Write both halves of a checkpoint with their matrices in 4 or 8 bits."""

    def __init__(self, folder: Path) -> None:
        """Start an empty pack in `folder`."""
        self._folder = folder
        self._entries: list[ManifestEntry] = []
        self._seen: set[str] = set()
        self._added: set[str] = set()
        self._tensors: tuple[dict[str, Any], dict[str, Any]] = ({}, {})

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
            if layer < LAYERS:
                return int(layer >= CUT)
            if layer == LAYERS:
                return None
        raise ValueError(f"unrecognized advisor tensor: {name}")

    def _add(self, name: str, half: int | None) -> None:
        with (self._folder / name).open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        size = (self._folder / name).stat().st_size
        self._entries.append(ManifestEntry(name, digest, half, size))

    def _flush(self, half: int, tensors: dict[str, "torch.Tensor"]) -> None:
        from safetensors import safe_open
        from safetensors.torch import save_file

        name = f"stage-{half}-{len(self._entries):05d}.safetensors"
        save_file(tensors, self._folder / name, metadata={"format": FORMAT})
        with safe_open(self._folder / name, framework="pt", device="cpu") as shard:
            for key in tensors:
                part = shard.get_slice(key)
                dtype, shape = part.get_dtype(), part.get_shape()
                tensor = {"file": name, "dtype": dtype, "shape": shape}
                if scales := WindowsPairStorage.scales(key, dtype, shape):
                    tensor["scales"] = list(scales)
                self._tensors[half][key] = tensor
        self._add(name, half)
        tensors.clear()

    def _shard(self, source: Path) -> None:
        import torch
        from safetensors import safe_open

        batches: tuple[dict[str, torch.Tensor], dict[str, torch.Tensor]] = ({}, {})
        sizes = [0, 0]
        with safe_open(source, framework="pt", device="cpu") as shard:
            for name in sorted(shard.keys()):
                half = self._half(name)
                if half is None:
                    continue
                if name in self._seen:
                    raise ValueError(f"duplicate tensor name: {name}")
                self._seen.add(name)
                tensor = shard.get_tensor(name)
                packed = {name: tensor}
                if tensor.dtype == torch.bfloat16 and tensor.ndim == MATRIX_RANK:
                    packed = WindowsPairStorage.encode(name, tensor)
                    self._added |= packed.keys() - {name}
                size = sum(t.numel() * t.element_size() for t in packed.values())
                batch = batches[half]
                if batch and sizes[half] + size > SHARD_BYTES:
                    self._flush(half, batch)
                    sizes[half] = 0
                batch.update(packed)
                sizes[half] += size
        for half, batch in enumerate(batches):
            if batch:
                self._flush(half, batch)

    def _finish(self, source: Path) -> str:
        """Add the configuration, the stage indexes and the manifest; return its digest."""
        PackedAdvisorSource.json_object(source / CONFIG)
        shutil.copyfile(source / CONFIG, self._folder / CONFIG)
        self._add(CONFIG, None)
        if (source / GENERATION_CONFIG).exists():
            PackedAdvisorSource.json_object(source / GENERATION_CONFIG)
            shutil.copyfile(source / GENERATION_CONFIG, self._folder / GENERATION_CONFIG)
            self._add(GENERATION_CONFIG, None)
        written = PackedAdvisorSource(self._folder)
        for half, tensors in enumerate(self._tensors):
            index = {"format": FORMAT, "stage": half, "tensors": tensors}
            name = written.index_name(half)
            (self._folder / name).write_bytes(json.dumps(index, sort_keys=True).encode())
            self._add(name, half)
            written.check(half)
        manifest = {
            "format": FORMAT,
            "cuts": [CUT],
            "files": [asdict(entry) for entry in self._entries],
        }
        (self._folder / MANIFEST).write_bytes(json.dumps(manifest, sort_keys=True).encode())
        return ModelStore.manifest_digest(written.manifest())

    @classmethod
    def _sources(cls, source: Path) -> tuple[list[Path], set[str] | None]:
        shards = sorted(source.glob("*.safetensors"))
        index = source / "model.safetensors.index.json"
        if not index.exists():
            return shards, None
        weights = PackedAdvisorSource.json_object(index).get("weight_map")
        if not isinstance(weights, dict) or not all(isinstance(v, str) for v in weights.values()):
            raise ValueError(f"{index.name} must map each tensor to a shard name")
        if set(weights.values()) != {p.name for p in shards}:
            raise ValueError("the checkpoint shards do not match the index")
        return shards, {name for name in weights if cls._half(name) is not None}

    def _reject_reserved(self) -> None:
        """A scale the pack adds must not take the name of a tensor the checkpoint already has."""
        if taken := self._added & self._seen:
            raise ValueError(f"reserved tensor name: {min(taken)}")

    @classmethod
    def pack(cls, source: Path, destination: Path) -> str:
        """Write a new directory of half-specific shards and return the ModelStore manifest digest.

        Raises:
            FileExistsError: The destination is already there.
            ValueError: The checkpoint is incomplete or holds a tensor that cannot be packed.
        """
        from safetensors import SafetensorError

        if destination.exists():
            raise FileExistsError(destination)
        sources, indexed_targets = cls._sources(source)
        with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
            folder = Path(tmp) / "pack"
            folder.mkdir()
            packer = cls(folder)
            for shard in sources:
                try:
                    packer._shard(shard)
                except SafetensorError as error:
                    raise ValueError(f"{shard.name}: {error}") from error
            packer._reject_reserved()
            if indexed_targets is not None and packer._seen != indexed_targets:
                raise ValueError("the target tensors do not match the checkpoint index")
            if not all(packer._tensors):
                raise ValueError("the source shards do not hold both halves")
            digest = packer._finish(source)
            folder.rename(destination)
        return digest
