"""One cloud task's own folders and the name of its container (RS-1)."""

import os
from dataclasses import dataclass
from pathlib import Path


@dataclass
class Space:
    """One task's own folders; `netns` names its container."""

    task_id: str
    root: Path
    work: Path
    home: Path
    netns: str
    seatbelt_roots: tuple[tuple[Path, os.stat_result], tuple[Path, os.stat_result]] | None = None
