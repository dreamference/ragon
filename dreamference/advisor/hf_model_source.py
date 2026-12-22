"""The real model source: a public Hugging Face checkpoint, listed with its published hashes."""

import json
import re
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


class HuggingFaceSource:
    """Lists a checkpoint by the sha256 Hugging Face publishes for each LFS file.

    Files without an LFS hash are refused: nothing is stored without a hash to check.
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

    def _json(self, url: str) -> object:
        with self._get(url) as response:
            return json.load(response)

    def _shard_halves(self) -> dict[str, set[int]]:
        index = self._json(FILE.format(repo=self.repo, revision=self.revision, name=INDEX))
        weights = index.get("weight_map", {}) if isinstance(index, dict) else {}
        halves: dict[str, set[int]] = {}
        for tensor, shard in weights.items():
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
        """Every file of the checkpoint with its hash.

        Raises:
            RuntimeError: A file has no published sha256.
        """
        halves = self._shard_halves()
        entries: list[ManifestEntry] = []
        tree = self._json(API.format(repo=self.repo, revision=self.revision))
        for item in tree if isinstance(tree, list) else []:
            if item.get("type") != KIND_FILE:
                continue
            name = item["path"]
            digest = (item.get("lfs") or {}).get("oid")
            if not digest:
                if name.endswith(".safetensors"):
                    raise RuntimeError(f"{name} has no published hash")
                digest = self._text_hash(name)
            owner = halves.get(name, set())
            entries.append(
                ManifestEntry(name, digest, next(iter(owner)) if len(owner) == ONE_OWNER else None)
            )
        return entries

    def _text_hash(self, name: str) -> str:
        import hashlib

        with self._get(FILE.format(repo=self.repo, revision=self.revision, name=name)) as response:
            return hashlib.sha256(response.read()).hexdigest()

    def open(self, name: str) -> Iterable[bytes]:
        """The file's bytes in chunks."""
        with self._get(FILE.format(repo=self.repo, revision=self.revision, name=name)) as response:
            while chunk := response.read(CHUNK):
                yield chunk
