"""Where the model comes from."""

from collections.abc import Iterable
from typing import Protocol

from dreamference.advisor.manifest_entry import ManifestEntry


class ModelSource(Protocol):
    """Where the model comes from; the product's is Hugging Face, tests inject their own."""

    def manifest(self) -> list[ManifestEntry]:
        """Every file of the model with its hash."""

    def open(self, name: str) -> Iterable[bytes]:
        """The file's bytes in chunks."""
