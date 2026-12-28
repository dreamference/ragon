"""What setup verified on this box, checked against what is on the disk now."""

import hashlib
import shutil
from pathlib import Path

from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState
from dreamference.advisor.store import ModelStore


class InstalledStage:
    """The one check of this box's stage that HTTP, `status` and the other box's requests share.

    The weights are compared by name and size: hashing 204 GB for every question is out. The engine
    program is hashed, as the engine itself does before it talks to another stage.
    """

    def __init__(self, root: Path, binary: str) -> None:
        """Binds the advisor directory and the engine's stage program."""
        self.root = root
        self.binary = binary

    def build(self) -> str:
        """The SHA-256 of the stage program that a start would run now; "" when there is none."""
        program = shutil.which(self.binary)
        try:
            if program:
                with Path(program).open("rb") as handle:
                    return hashlib.file_digest(handle, "sha256").hexdigest()
        except OSError:
            pass
        return ""

    def record(self) -> StageRecord | None:
        """What setup recorded; None unless every model file and that very program are still here."""
        state = AdvisorState.read(self.root)
        if (
            not state.installed
            or state.half is None
            or state.half not in range(state.layout().stages)
            or not ModelStore(self.root).holds(state.files)
            or not state.build
            or self.build() != state.build
        ):
            return None
        return StageRecord(
            state.half, state.build, state.manifest, state.split, state.draft, state.weights
        )
