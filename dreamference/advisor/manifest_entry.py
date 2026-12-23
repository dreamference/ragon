"""One file of the model manifest."""

from dataclasses import dataclass


@dataclass(frozen=True)
class ManifestEntry:
    """One model file: its relative name, SHA-256 and the half that needs it (None: both)."""

    name: str
    sha256: str
    half: int | None = None
