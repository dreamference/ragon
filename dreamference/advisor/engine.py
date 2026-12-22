"""The advisor engine seam: what setup, status and remove need from it, and a stub with no model."""

from pathlib import Path
from typing import Protocol


class AdvisorEngine(Protocol):
    """The engine of one advisor half. The real one arrives behind this seam."""

    def unavailable(self) -> str:
        """Why this box has no engine to run, or "" when it has one."""

    def load(self, model_dir: Path, half: int) -> None:
        """Loads this box's half of the model from `model_dir`."""

    def unload(self) -> None:
        """Stops the engine and frees its memory."""

    def healthy(self) -> bool:
        """Whether the loaded half answers."""

    def endpoint(self) -> tuple[str, str]:
        """The address the loaded half answers on and the path of its pinned CA PEM ("" when none)."""
