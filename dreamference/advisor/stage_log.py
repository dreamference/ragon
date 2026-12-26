"""What setup may show of the log that a stage of the advisor writes."""

import os
import re
from pathlib import Path
from typing import Final

LINE_CHARS: Final[int] = 200
TAIL_BYTES: Final[int] = 64 * 1024  # the last message is in there; the log only ever grows
IN_LOG: Final[str] = "the reason is in the log"
# How the messages of the two stage programs start, and the one of stage 0's front that is known word for
# word. Anything else in the log is another program's text.
OWN: Final[re.Pattern[str]] = re.compile(
    r"(?:ragon-mac-stage|ragon-glm53-pair|memory guard): |stage \d+(?:: | listening on port )"
    r"|OSError: \[Errno \d+\] Address already in use$"
)
ADDRESS: Final[str] = "<address>"
PORT: Final[str] = r"(?::\d+)?"
ADDRESSES: Final[re.Pattern[str]] = re.compile(
    rf"(?<![\w.])\d{{1,3}}(?:\.\d{{1,3}}){{3}}(?![\w.]*\w){PORT}"
    # IPv6, also in brackets or with a zone: at least two colons, and none of a word before it.
    r"|(?<![\w:])\[?(?:[0-9A-Fa-f]{0,4}:){2,7}(?:[0-9A-Fa-f.]*[0-9A-Fa-f]|(?<=::))(?:%\w+)?"
    rf"(?:\]{PORT})?"
)
HOMES: Final[re.Pattern[str]] = re.compile(
    r"(?:[A-Za-z]:)?[\\/](?:home|Users)[\\/][^\\/\s:;,'\"]+|/root(?![\w.-])"
)


class StageLog:
    """The log of one start: what was written before it is an earlier start's."""

    def __init__(self, path: Path, peer: str = "") -> None:
        """Marks where this start begins; `peer` is the host its stage connects to, "" for none."""
        self.path = path
        self._peer = peer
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

    def said(self) -> str:
        """The last line when it is a stage program's own message, `IN_LOG` when not, "" for none.

        People copy what setup prints into bug reports. So the line has no address and no home folder.
        """
        lines = self.tail().decode("utf-8", "replace").split("\n")
        last = next((line.strip() for line in reversed(lines) if line.strip()), "")
        if last and not OWN.match(last):
            return IN_LOG
        return self._cleaned(last)[:LINE_CHARS]

    def _cleaned(self, line: str) -> str:
        line = re.sub(rf"{re.escape(str(Path.home()))}(?![\w.-])", "~", line)
        line = ADDRESSES.sub(ADDRESS, HOMES.sub("~", line))
        if not self._peer:
            return line
        return re.sub(rf"(?<![\w.-]){re.escape(self._peer)}(?![\w-]){PORT}", ADDRESS, line)
