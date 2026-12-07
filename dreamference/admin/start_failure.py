"""Why a `server start` failed, as one of three causes the Admin server page can offer a retry for.

The page never sees a raw log line: `server.logs` answers only the cause name.
"""

from __future__ import annotations

import re
from typing import Final

PORT: Final[str] = "port"
GPU: Final[str] = "gpu"
MEMORY: Final[str] = "memory"
CAUSES: Final[tuple[str, ...]] = (PORT, GPU, MEMORY)
TAIL_BYTES: Final[int] = 16384

_PATTERNS: Final[tuple[tuple[str, re.Pattern[str]], ...]] = (
    (
        PORT,
        re.compile(
            r"address already in use|port is already allocated|port \d+ is (?:already )?in use"
            r"|bind: .*in use|EADDRINUSE",
            re.I,
        ),
    ),
    (
        GPU,
        re.compile(
            r"all CUDA-capable devices are busy|gpu (?:is )?(?:busy|taken|in use|locked)"
            r"|no free gpu|(?:gpu|cuda|nvidia)[^\n]{0,40}device or resource busy|gpu lock",
            re.I,
        ),
    ),
    (
        MEMORY,
        re.compile(
            r"not enough (?:gpu )?memory|out of memory|\boom\b|cannot allocate memory|memory guard",
            re.I,
        ),
    ),
)


def classify(text: str) -> str | None:
    """The cause a start's output names (`port`, `gpu` or `memory`), or None when it names none.

    A port clash is checked first and a busy GPU before memory, so "CUDA out of memory" reads as
    memory while "all devices busy" does not.
    """
    tail = text[-TAIL_BYTES:]
    for cause, pattern in _PATTERNS:
        if pattern.search(tail):
            return cause
    return None
