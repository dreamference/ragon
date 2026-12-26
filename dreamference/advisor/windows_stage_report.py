"""What the Windows stage's service last said of itself, as one reading of its file."""

import json
import time
from pathlib import Path
from typing import Any, Final, NamedTuple

KEPT_S: Final = 10  # `STATE_KEPT` in advisor_answers.rs
STOPPED: Final = "stopped"


class WindowsStageReport(NamedTuple):
    """Every field that `Told::tell` in advisor_stage.rs writes, all of the same moment.

    The service writes over the old text and cuts the rest off afterwards, so a reading can find a
    mixture of two reports. That is no report, and neither is one with a field too few.

    `instance` is the process of the service that wrote it (`WindowsServiceManager.instance`).
    """

    half: int
    state: str
    why: str
    build: str
    manifest: str
    split: str
    instance: str
    at: int  # in seconds, by the clock of this box

    @classmethod
    def read(cls, path: Path) -> "WindowsStageReport | None":
        """The report in `path`; None when no whole one is there."""
        try:
            said = json.loads(path.read_text("utf-8"))
        except (OSError, ValueError):
            return None
        if not isinstance(said, dict):
            return None
        fields: dict[str, Any] = {name: said.get(name) for name in cls._fields}
        if any(type(fields[name]) is not kind for name, kind in cls.__annotations__.items()):
            return None
        return cls(**fields)

    def current(self) -> bool:
        """Whether it holds now: the service renews it every two seconds and says when it stops."""
        return self.state == STOPPED or abs(time.time() - self.at) < KEPT_S
