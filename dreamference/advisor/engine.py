"""The advisor engine seam: what setup, status and remove need from it, and a stub with no model."""

from pathlib import Path
from typing import Protocol


class AdvisorEngine(Protocol):
    """The engine of one advisor half. The real one arrives behind this seam."""

    def load(self, model_dir: Path, half: int) -> None:
        """Loads this box's half of the model from `model_dir`."""

    def unload(self) -> None:
        """Stops the engine and frees its memory."""

    def healthy(self) -> bool:
        """Whether the loaded half answers."""


class StubAdvisorEngine:
    """Remembers what it was asked; loads nothing."""

    def __init__(self) -> None:
        """Starts unloaded and healthy-when-loaded."""
        self.loaded_half: int | None = None
        self.fail_health = False

    def load(self, model_dir: Path, half: int) -> None:
        """Records the half."""
        self.loaded_half = half

    def unload(self) -> None:
        """Forgets the half."""
        self.loaded_half = None

    def healthy(self) -> bool:
        """True while a half is loaded and `fail_health` is off."""
        return self.loaded_half is not None and not self.fail_health
