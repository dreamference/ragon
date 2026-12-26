"""A model source that makes its files on this box."""

from abc import ABC, abstractmethod
from collections.abc import Iterable

from dreamference.advisor.manifest_entry import ManifestEntry


class MakingSource(ABC):
    """A ModelSource that needs room of its own while ModelStore asks it for files."""

    @abstractmethod
    def manifest(self) -> list[ManifestEntry]:
        """Every file of the model with its hash."""

    @abstractmethod
    def open(self, name: str) -> Iterable[bytes]:
        """The file's bytes in chunks."""

    @abstractmethod
    def check(self, missing: list[ManifestEntry]) -> None:
        """Asked before anything is downloaded.

        Raises:
            RuntimeError: This box cannot make `missing`.
        """

    @abstractmethod
    def scratch(self, missing: list[ManifestEntry]) -> int:
        """The bytes of disk that making `missing` takes beside the files themselves."""

    @abstractmethod
    def finish(self) -> None:
        """Deletes what the making left; every file of the half is there."""
