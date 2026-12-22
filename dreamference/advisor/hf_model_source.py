"""The real model source: a public Hugging Face checkpoint, listed with its published hashes."""

import hashlib
import json
import re
import time
import urllib.request
from collections.abc import Callable, Iterable
from typing import Any, Final

from dreamference.advisor.manifest_entry import ManifestEntry

REPO: Final[str] = "nvidia/GLM-5.3-Flash-NVFP4"
REVISION: Final[str] = "1d00738646cbb0c6d0a9eb403dac5f366f1473a7"  # the commit the build pins
MANIFEST_SHA256: Final[str] = "93cef40c71a66910ca1ad1bb547b1a922941eaf52bf10336811e33ca9a6dc984"
API: Final[str] = "https://huggingface.co/api/models/{repo}/tree/{revision}?recursive=1"
FILE: Final[str] = "https://huggingface.co/{repo}/resolve/{revision}/{name}"
INDEX: Final[str] = "model.safetensors.index.json"
CHUNK: Final[int] = 1 << 20
LAYER_RE: Final[re.Pattern[str]] = re.compile(r"\.layers\.(\d+)\.")
FIRST_LAYER_OF_HALF_1: Final[int] = 24
ONE_OWNER: Final[int] = 1
EMBED: Final[str] = "embed"
HEAD_MARKERS: Final[tuple[str, ...]] = ("lm_head", ".norm.")
KIND_FILE: Final[str] = "file"
TIMEOUT_S: Final[int] = 60
METADATA_FILE_LIMIT: Final[int] = 16 * CHUNK
METADATA_TOTAL_LIMIT: Final[int] = 64 * CHUNK
TREE_ENTRY_LIMIT: Final[int] = 128
TENSOR_LIMIT: Final[int] = 500_000  # the pinned index lists 147,661; its bytes are capped too
METADATA_TIMEOUT_S: Final[int] = 120


class HuggingFaceSource:
    """Lists a checkpoint by the sha256 Hugging Face publishes for each LFS file.

    Weight files need an LFS hash. Other files are hashed within the metadata budget.
    A shard belongs to half 0 or half 1 by the layers its tensors hold (per the index; the
    embedding is half 0's, the final norm and head half 1's); a shard holding both halves,
    and every non-weight file, is for both.
    """

    def __init__(
        self,
        repo: str = REPO,
        get: Callable[[str], Any] | None = None,
        revision: str = REVISION,
    ) -> None:
        """Binds the checkpoint.

        Args:
            repo (str): The checkpoint.
            get (Callable | None): url -> readable response (urllib by default).
            revision (str): The checkpoint's pinned commit.
        """
        self.repo = repo
        self.revision = revision
        self._get = get or (lambda url: urllib.request.urlopen(url, timeout=TIMEOUT_S))

    def _metadata(self, url: str, budget: list[int], deadline: float) -> Iterable[bytes]:
        if time.monotonic() >= deadline:
            raise RuntimeError("checkpoint metadata timed out")
        remaining = METADATA_FILE_LIMIT
        with self._get(url) as response:
            # read1 returns after an available chunk instead of filling the entire request.
            read = getattr(response, "read1", response.read)
            while chunk := read(min(CHUNK, remaining + 1, budget[0] + 1)):
                remaining -= len(chunk)
                budget[0] -= len(chunk)
                if remaining < 0 or budget[0] < 0:
                    raise RuntimeError("checkpoint metadata exceeds its byte limit")
                if time.monotonic() >= deadline:
                    raise RuntimeError("checkpoint metadata timed out")
                yield chunk
            if time.monotonic() >= deadline:
                raise RuntimeError("checkpoint metadata timed out")

    def _json(self, url: str, budget: list[int], deadline: float) -> object:
        try:
            return json.loads(b"".join(self._metadata(url, budget, deadline)))
        except (ValueError, RecursionError) as error:
            raise RuntimeError("checkpoint metadata is not valid JSON") from error

    def _shard_halves(self, budget: list[int], deadline: float) -> dict[str, set[int]]:
        url = FILE.format(repo=self.repo, revision=self.revision, name=INDEX)
        index = self._json(url, budget, deadline)
        weights = index.get("weight_map") if isinstance(index, dict) else None
        if not isinstance(weights, dict) or len(weights) > TENSOR_LIMIT:
            raise RuntimeError("checkpoint index is invalid or has too many tensors")
        halves: dict[str, set[int]] = {}
        for tensor, shard in weights.items():
            if not isinstance(shard, str):
                raise RuntimeError("checkpoint index contains an invalid shard")
            found = LAYER_RE.search(tensor)
            if found:
                half = int(int(found.group(1)) >= FIRST_LAYER_OF_HALF_1)
                halves.setdefault(shard, set()).add(half)
            elif EMBED in tensor:
                halves.setdefault(shard, set()).add(0)
            elif any(m in tensor for m in HEAD_MARKERS) or tensor.startswith("model.norm"):
                halves.setdefault(shard, set()).add(1)
            else:
                halves.setdefault(shard, set()).update((0, 1))
        return halves

    def manifest(self) -> list[ManifestEntry]:
        """Every file of the checkpoint with its hash and size.

        Raises:
            RuntimeError: A file has no published sha256 or size.
        """
        budget = [METADATA_TOTAL_LIMIT]
        deadline = time.monotonic() + METADATA_TIMEOUT_S
        halves = self._shard_halves(budget, deadline)
        entries: list[ManifestEntry] = []
        url = API.format(repo=self.repo, revision=self.revision)
        tree = self._json(url, budget, deadline)
        if not isinstance(tree, list) or len(tree) > TREE_ENTRY_LIMIT:
            raise RuntimeError("checkpoint tree is invalid or has too many entries")
        for item in tree:
            if item.get("type") != KIND_FILE:
                continue
            name = item["path"]
            size = item.get("size")
            if not isinstance(size, int) or size < 0:
                raise RuntimeError(f"{name} has no published size")
            digest = (item.get("lfs") or {}).get("oid")
            if not digest:
                if name.endswith(".safetensors"):
                    raise RuntimeError(f"{name} has no published hash")
                digest_builder = hashlib.sha256()
                url = FILE.format(repo=self.repo, revision=self.revision, name=name)
                for chunk in self._metadata(url, budget, deadline):
                    digest_builder.update(chunk)
                digest = digest_builder.hexdigest()
            owner = halves.get(name, set())
            half = next(iter(owner)) if len(owner) == ONE_OWNER else None
            entries.append(ManifestEntry(name, digest, half, size))
        return entries

    def open(self, name: str) -> Iterable[bytes]:
        """The file's bytes in chunks."""
        with self._get(FILE.format(repo=self.repo, revision=self.revision, name=name)) as response:
            while chunk := response.read(CHUNK):
                yield chunk
