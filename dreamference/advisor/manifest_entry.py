"""One file of the model manifest."""

from dataclasses import dataclass


@dataclass(frozen=True)
class ManifestEntry:
    """One model file: its relative name, SHA-256, the half that needs it (None: both) and its size."""

    name: str
    sha256: str
    half: int | None = None
    size: int = 0  # bytes, as its source lists them
