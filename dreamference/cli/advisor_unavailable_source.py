"""The model source of a build without the advisor engine."""

from collections.abc import Iterable
from typing import Final

from dreamference.advisor import ManifestEntry

UNAVAILABLE: Final[str] = "The Advisor engine is not part of this build yet."


class AdvisorUnavailableSource:
    """The model source of a build without the engine: refuses with a clear line."""

    def manifest(self) -> list[ManifestEntry]:
        """Refuses."""
        raise RuntimeError(UNAVAILABLE)

    def open(self, name: str) -> Iterable[bytes]:
        """Refuses."""
        raise RuntimeError(UNAVAILABLE)
