"""The advisor engine seam: what setup, status and remove need from it, and a stub with no model."""

from pathlib import Path
from typing import Protocol


class AdvisorEngine(Protocol):
    """The engine of one advisor half. The real one arrives behind this seam."""

    def unavailable(self) -> str:
        """Why this box has no engine to run, or "" when it has one."""

    def load(self, model_dir: Path, half: int) -> None:
        """Loads this box's half from `model_dir`; returns once it listens, else raises."""

    def unload(self) -> None:
        """Stops the engine and any running answer; returns once their memory is free."""

    def healthy(self) -> bool:
        """Whether the pair answers: this half serves and the other one replied."""

    def identity(self) -> tuple[str, str]:
        """The engine program's digest and the layers of each half; the other box must have the same."""

    def endpoint(self) -> tuple[str, str]:
        """The address the loaded half answers on and the path of its pinned CA PEM ("" when none)."""
