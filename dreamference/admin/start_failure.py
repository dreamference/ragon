"""Why a `server start` failed, as one of three causes the Admin server page can offer a retry for.

The page never sees a raw log line: `server.logs` answers only the cause name.
"""

from __future__ import annotations

import contextlib
import queue
import re
import subprocess
import threading
import time
from collections.abc import Mapping
from typing import Final

PORT: Final[str] = "port"
GPU: Final[str] = "gpu"
MEMORY: Final[str] = "memory"
CAUSES: Final[tuple[str, ...]] = (PORT, GPU, MEMORY)
MIN_CONTEXT: Final = 256
MAX_CONTEXT: Final = 4_194_304
TAIL_BYTES: Final[int] = 16384
ENGINES: Final[tuple[str, ...]] = ("ragon", "sglang")
ENGINE_INPUT: Final[str] = "engine"
CONTEXT_INPUT: Final[str] = "maxContext"
# The host-safety refusal ends the start before any load. Its prose speaks of the OOM killer, so it
# is read first: none of the three retries can install a missing prerequisite.
_HOST_REFUSAL: Final[re.Pattern[str]] = re.compile(
    r"Refusing to load: \d+ host safety|starving the host with no OOM kill"
)

# A strix-halo node whose graphics memory holds no session: the same with or without the drafter and at
# the smallest context, so only the firmware setting the refusal names helps, never a retry.
_CAPACITY_REFUSAL: Final[re.Pattern[str]] = re.compile(
    r"Not enough GPU memory for one ragon-serve session|graphics memory carve-out is too small"
)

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
    if _HOST_REFUSAL.search(tail) or _CAPACITY_REFUSAL.search(tail):
        return None
    for cause, pattern in _PATTERNS:
        if pattern.search(tail):
            return cause
    return None


def docker_events(argv: list[str], timeout: int) -> str:
    """Read one bounded snapshot. An incomplete or oversized probe has no usable events."""
    deadline = time.monotonic() + timeout
    # Unbuffered, so each read answers with what the pipe holds.
    with subprocess.Popen(
        argv, bufsize=0, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    ) as child:
        # A thread, not `select`: Windows selects on sockets only.
        answer: queue.Queue[bytes | OSError] = queue.Queue()
        reader = threading.Thread(target=_drain, args=(child, answer), daemon=True)
        reader.start()
        try:
            return _event_output(child, argv, deadline, answer)
        finally:
            if child.poll() is None:
                child.kill()
            reader.join(1)


def _drain(child: subprocess.Popen[bytes], answer: queue.Queue[bytes | OSError]) -> None:
    """Read a pipe to its end, or one byte past the limit, and hand over what arrived."""
    assert child.stdout is not None
    output = bytearray()
    try:
        while len(output) <= TAIL_BYTES:
            chunk = child.stdout.read(TAIL_BYTES + 1 - len(output))
            if not chunk:
                break
            output.extend(chunk)
    except OSError as error:
        answer.put(error)
        return
    answer.put(bytes(output))


def _event_output(
    child: subprocess.Popen[bytes],
    argv: list[str],
    deadline: float,
    answer: queue.Queue[bytes | OSError],
) -> str:
    """The drained output of a probe that finished within the byte and time limits."""
    output: bytes | OSError | None = None
    with contextlib.suppress(queue.Empty):
        output = answer.get(timeout=max(0, deadline - time.monotonic()))
    if output is None:
        raise TimeoutError("event probe timed out")
    if isinstance(output, OSError):
        raise output
    if len(output) > TAIL_BYTES:
        raise ValueError("event probe exceeded its limit")
    if child.wait(timeout=max(0, deadline - time.monotonic())):
        raise subprocess.CalledProcessError(child.returncode, argv)
    return output.decode("utf-8", "replace")


def retry_settings(inputs: Mapping[str, object]) -> dict[str, object] | None:
    """What a retry must repeat of the failed attempt's inputs, beside its port.

    Returns:
        dict[str, object] | None: The engine, context cap and switches the attempt asked for; None
            when it asked for anything else, so no retry can stand for it.
    """
    kept: dict[str, object] = {}
    for name, value in inputs.items():
        if name == PORT or value is None or value is False:
            continue
        engine = name == ENGINE_INPUT and value in ENGINES
        cap = name == CONTEXT_INPUT and type(value) is int and MIN_CONTEXT <= value <= MAX_CONTEXT
        switch = name in ("noDraft", "noGate") and value is True
        if not (engine or cap or switch):
            return None
        kept[name] = value
    return kept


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
