"""A stub advisor engine with no model: remembers what it was asked."""

from pathlib import Path

from dreamference.advisor.stage_record import StageRecord


class StubAdvisorEngine:
    """Remembers what it was asked; loads nothing."""

    def __init__(self) -> None:
        """Starts unloaded and healthy-when-loaded."""
        self.loaded_half: int | None = None
        self.fail_health = False
        self.records: dict[int, StageRecord | None] = {}

    def unavailable(self) -> str:
        """The stub always runs."""
        return ""

    def cannot_draft(self, model_dir: Path | None, half: int) -> str:
        """The stub drafts."""
        return ""

    def cannot_hold_8bit(self) -> str:
        """The stub knows every form."""
        return ""

    def port_refusal(self, half: int) -> str:
        """The stub takes no port."""
        return ""

    def load(self, model_dir: Path, half: int) -> None:
        """Records the half."""
        self.loaded_half = half

    def admit_drafts(self, model_dir: Path) -> None:
        """The stub always has the memory."""

    def unload(self) -> None:
        """Forgets the half."""
        self.loaded_half = None

    def healthy(self) -> bool:
        """True while a half is loaded and `fail_health` is off."""
        return self.loaded_half is not None and not self.fail_health

    def stages(self) -> dict[int, StageRecord | None]:
        """The records it was given."""
        return self.records

    def identity(self) -> tuple[str, str]:
        """A fixed build and split."""
        return "stub", "0-0/1-1"

    def endpoint(self) -> tuple[str, str]:
        """A fixed local address and no CA."""
        return "http://127.0.0.1:8730", ""
