"""The advisor engine seam: what setup, status and remove need from it, and a stub with no model."""

from pathlib import Path
from typing import Protocol

from dreamference.advisor.stage_record import StageRecord


class AdvisorEngine(Protocol):
    """The engine of one advisor stage. The real one arrives behind this seam."""

    def unavailable(self) -> str:
        """Why this box has no engine to run, or "" when it has one."""

    def cannot_draft(self, model_dir: Path | None, half: int) -> str:
        """Why this box cannot draft, or ""; without `model_dir` only the program is asked."""

    def cannot_hold_8bit(self) -> str:
        """Why the program here cannot hold its weights at 8 bits, or ""."""

    def port_refusal(self, half: int) -> str:
        """Why another program keeps `half` from its ports, or ""; asked while nothing is changed yet."""

    def load(self, model_dir: Path, half: int) -> None:
        """Loads this box's half from `model_dir`; returns once it listens, else raises."""

    def admit_drafts(self, model_dir: Path) -> None:
        """Raises a RuntimeError when a question to half 0 finds no memory for its drafts; loads nothing."""

    def unload(self) -> None:
        """Stops the engine and any running answer; returns once their memory is free."""

    def healthy(self) -> bool:
        """Whether the setup answers: this stage serves and the others replied."""

    def stages(self) -> dict[int, StageRecord | None]:
        """What the stage of every machine runs, by stage; None for one that does not answer."""

    def identity(self) -> tuple[str, str]:
        """The engine program's digest and the layers of each stage; every machine must have the same."""

    def endpoint(self) -> tuple[str, str]:
        """The address the loaded half answers on and the path of its pinned CA PEM ("" when none)."""
