"""What setup may show of the log that a stage of the advisor writes."""

import os
import re
from pathlib import Path
from typing import Final

TAIL_BYTES: Final[int] = 64 * 1024  # only read the end of this start's log
IN_LOG: Final[str] = "the reason is in the log"
# The line with which a stage says that its load is over; its wait for the next one starts there.
LOADED: Final[re.Pattern[bytes]] = re.compile(rb"^stage \d+: .* loaded in ", re.MULTILINE)
NO_MEMORY: Final[str] = "not enough free memory"
CLOSE_OTHERS: Final[str] = "Close other programs and try again"
PROGRAM: Final[str] = r"ragon-(?:mac-stage|glm53-pair): "
# A log line chooses a sentence. Only bounded decimal fields may fill its placeholders.
REFUSALS: Final = (
    (
        r"ragon-mac-stage: refused: the Mac advisor chain is switched off "
        r"\(RAGON_ADVISOR_MAC_CHAIN=1 turns it on\)",
        "the Mac advisor chain is switched off. Set RAGON_ADVISOR_MAC_CHAIN=1 to turn it on",
    ),
    (
        PROGRAM + r"refused: (?:advisor stage [012] needs|the stage plans) "
        r"([0-9]{1,12}) MiB and must leave ([0-9]{1,12}) MiB available(?:, but only .*)?",
        NO_MEMORY + ". The stage needs {} MiB and must leave {} MiB free",
    ),
    (
        r"memory guard: (?:[0-9]+ MiB available, below 16 GiB; deferring stage"
        r"|MemAvailable [0-9]+ MiB is below the [0-9]+ MiB floor; the stage exits .*)",
        f"{NO_MEMORY}. {CLOSE_OTHERS}",
    ),
    (
        r"port ([0-9]{1,5}) is already in use\. .*",
        "port {} is already in use. Stop the program that holds it, then start again",
    ),
    (
        r"(?:OSError: \[Errno [0-9]+\] |" + PROGRAM + r"cannot listen on \S+ port [0-9]+: )"
        r"Address already in use",
        "the listening port is already in use",
    ),
    (
        PROGRAM + r"(?:cannot open (?:config\.json|model\.safetensors\.index\.json|.+\.safetensors)"
        r"|config\.json: .*|truncated shard .*|bad header length in .*|the index lacks .*)",
        "check that the model files are present and match the configured model",
    ),
    (
        r"stage [01]: stage ([12]) is not there: .*",
        "cannot reach stage {}. Check that it is running",
    ),
)


class StageLog:
    """The log of one start: what was written before it is an earlier start's."""

    def __init__(self, path: Path) -> None:
        """Marks where this start begins."""
        self.path = path
        self._start = path.stat().st_size if path.exists() else 0

    @property
    def name(self) -> str:
        """The log's path as a message shows it: from the home folder on when it is in there."""
        home = Path.home()
        inside = self.path.is_relative_to(home)
        return f"~/{self.path.relative_to(home).as_posix()}" if inside else str(self.path)

    def tail(self) -> bytes:
        """The end of what this start logged, at most `TAIL_BYTES`."""
        try:
            with self.path.open("rb") as handle:
                handle.seek(max(self._start, handle.seek(0, os.SEEK_END) - TAIL_BYTES))
                return handle.read(TAIL_BYTES)
        except FileNotFoundError:
            return b""

    def reason(self) -> str:
        """Describe a recognized refusal without copying stage text to the terminal."""
        lines = self.tail().decode("utf-8", "replace").split("\n")
        last = next((line.strip() for line in reversed(lines) if line.strip()), "")
        for pattern, sentence in REFUSALS:
            if match := re.fullmatch(pattern, last):
                return sentence.format(*(int(value) for value in match.groups()))
        return IN_LOG
