"""Why a `server start` failed, as one of three causes the Admin server page can offer a retry for.

The page never sees a raw log line: `server.logs` answers only the cause name.
"""

from __future__ import annotations

import os
import re
import select
import subprocess
import time
from typing import Final

PORT: Final[str] = "port"
GPU: Final[str] = "gpu"
MEMORY: Final[str] = "memory"
CAUSES: Final[tuple[str, ...]] = (PORT, GPU, MEMORY)
MIN_CONTEXT: Final = 256
MAX_CONTEXT: Final = 4_194_304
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
            # A tail cut inside `--oom-score-adj` leaves the flag's end without its dashes.
            r"not enough (?:gpu )?memory|out of memory|\boom\b(?!-score|-kill-disable)"
            r"|cannot allocate memory|memory guard",
            re.I,
        ),
    ),
)

# What a log echoes back says what was asked for, not what went wrong: the launch line, the argument
# list of a failed subprocess, and any long option quoted elsewhere.
_ECHOES: Final[re.Pattern[str]] = re.compile(
    r"Starting [^\n]*Server: [^\n]*|Command '\[[^\n]*\]'|(?<![\w-])--[A-Za-z][\w-]*(?:=[^\s'\",\]]*)?"
)


def classify(text: str) -> str | None:
    """The cause a start's output names (`port`, `gpu` or `memory`), or None when it names none.

    A port clash is checked first and a busy GPU before memory, so "CUDA out of memory" reads as
    memory while "all devices busy" does not. Echoed commands and arguments are not evidence.
    """
    tail = _ECHOES.sub(" ", text[-TAIL_BYTES:])
    for cause, pattern in _PATTERNS:
        if pattern.search(tail):
            return cause
    return None


def docker_events(argv: list[str], timeout: int) -> str:
    """Read one bounded snapshot. An incomplete or oversized probe has no usable events."""
    deadline = time.monotonic() + timeout
    with subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        try:
            return _event_output(child, argv, deadline)
        finally:
            if child.poll() is None:
                child.kill()


def _event_output(child: subprocess.Popen[bytes], argv: list[str], deadline: float) -> str:
    """Drain a pipe up to the byte and time limits."""
    assert child.stdout is not None
    output = bytearray()
    while len(output) <= TAIL_BYTES:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([child.stdout], [], [], remaining)[0]:
            raise TimeoutError("event probe timed out")
        chunk = os.read(child.stdout.fileno(), TAIL_BYTES + 1 - len(output))
        if not chunk:
            if child.wait(timeout=max(0, deadline - time.monotonic())):
                raise subprocess.CalledProcessError(child.returncode, argv)
            return output.decode("utf-8", "replace")
        output.extend(chunk)
    raise ValueError("event probe exceeded its limit")


def attempted_context(text: str, requested: object) -> int | None:
    """Use the failed engine plan and/or the recorded request, taking the smaller cap."""
    limits = []
    if type(requested) is int and MIN_CONTEXT <= requested <= MAX_CONTEXT:
        limits.append(requested)
    plan = re.search(
        r"ragon-serve's plan: [0-9]{1,6} sessions x ([0-9,]{1,10}) tokens, batch ", text
    )
    if plan and re.fullmatch(r"[1-9][0-9]{0,2}(?:,[0-9]{3})*|[1-9][0-9]{0,6}", plan[1]):
        effective = int(plan[1].replace(",", ""))
        if effective <= MAX_CONTEXT:
            limits.append(effective)
    return min(limits, default=None)
