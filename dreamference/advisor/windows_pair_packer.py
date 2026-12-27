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
    pass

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

    @classmethod
    def batches(cls, shard: Path) -> list[tuple[int, list[str]]]:
        """The packed files that one checkpoint file becomes, in order: each its half and tensors.

        Raises:
            ValueError: The file holds a tensor that is not the advisor's.
        """
        import torch
        from safetensors import safe_open

        done: list[tuple[int, list[str]]] = []
        open_batches: tuple[list[str], list[str]] = ([], [])
        sizes = [0, 0]
        with safe_open(shard, framework="pt", device="cpu") as opened:
            for name in sorted(opened.keys()):
                half = cls._half(name)
                if half is None:
                    continue
                tensor = opened.get_tensor(name)
                size = tensor.numel() * tensor.element_size()
                if tensor.dtype == torch.bfloat16 and tensor.ndim == MATRIX_RANK:
                    size = sum(WindowsPairStorage.stored_bytes(name, *tensor.shape))
                if open_batches[half] and sizes[half] + size > SHARD_BYTES:
                    done.append((half, open_batches[half].copy()))
                    open_batches[half].clear()
                    sizes[half] = 0
                open_batches[half].append(name)
                sizes[half] += size
        return done + [(half, names) for half, names in enumerate(open_batches) if names]

    @staticmethod
    def encode(shard: Path, names: list[str]) -> tuple[bytes, set[str]]:
        """One packed file of a checkpoint file's tensors, and the names of the scales it adds.

        Raises:
            ValueError: A matrix cannot be packed.
        """
        import torch
        from safetensors import safe_open
        from safetensors.torch import save

        tensors: dict[str, torch.Tensor] = {}
        with safe_open(shard, framework="pt", device="cpu") as opened:
            for name in names:
                tensor = opened.get_tensor(name)
                if tensor.dtype == torch.bfloat16 and tensor.ndim == MATRIX_RANK:
                    tensors.update(WindowsPairStorage.encode(name, tensor))
                else:
                    tensors[name] = tensor
        return save(tensors, metadata={"format": FORMAT}), tensors.keys() - set(names)

    @staticmethod
    def file_name(half: int, number: int) -> str:
        """The name of a packed file; the numbers go through both halves."""
        return f"stage-{half}-{number:05d}.safetensors"

    @staticmethod
    def index(folder: Path, half: int, names: list[str]) -> bytes:
        """The file that describes the tensors of one half's packed files in `folder`."""
        from safetensors import safe_open

        tensors: dict[str, dict[str, Any]] = {}
        for name in names:
            with safe_open(folder / name, framework="pt", device="cpu") as shard:
                parts = {key: shard.get_slice(key) for key in shard.keys()}  # noqa: SIM118
                shapes = {key: (p.get_dtype(), p.get_shape()) for key, p in parts.items()}
            for key, (dtype, shape) in shapes.items():
                tensors[key] = {"file": name, "dtype": dtype, "shape": shape}
                if scales := WindowsPairStorage.scales(key, dtype, shape):
                    tensors[key]["scales"] = list(scales)
        index = {"format": FORMAT, "stage": half, "tensors": tensors}
        return json.dumps(index, sort_keys=True).encode()

    def _add(self, name: str, half: int | None) -> None:
        with (self._folder / name).open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        size = (self._folder / name).stat().st_size
        self._entries.append(ManifestEntry(name, digest, half, size))

    def _shard(self, source: Path) -> None:
        for half, names in self.batches(source):
            if taken := self._seen.intersection(names):
                raise ValueError(f"duplicate tensor name: {min(taken)}")
            self._seen.update(names)
            data, added = self.encode(source, names)
            self._added |= added
            name = self.file_name(half, len(self._entries))
            (self._folder / name).write_bytes(data)
            self._add(name, half)

    def _weights(self, half: int) -> list[str]:
        return [entry.name for entry in self._entries if entry.half == half]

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
        for half in (0, 1):
            name = written.index_name(half)
            (self._folder / name).write_bytes(self.index(self._folder, half, self._weights(half)))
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
            if not (packer._weights(0) and packer._weights(1)):
                raise ValueError("the source shards do not hold both halves")
            digest = packer._finish(source)
            folder.rename(destination)
        return digest
