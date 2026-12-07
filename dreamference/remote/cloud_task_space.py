"""One cloud task's own folders and namespace (RS-1)."""

from dataclasses import dataclass
from pathlib import Path


@dataclass
class Space:
    """One task's own folders and namespace."""

    task_id: str
    root: Path
    work: Path
    home: Path
    netns: str
