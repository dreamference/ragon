"""The memory cap of a Mac sidecar (C3, SG7).

macOS does not enforce a resident-set limit, so the daemon reads its own physical footprint and ends
when it is past its cap; launchd starts it again.
"""

import ctypes
import os
import sys
import threading
import time
from collections.abc import Callable
from typing import Final

LIMIT_OPTION: Final[str] = "--memory-limit-bytes"
INTERVAL_SECONDS: Final[float] = 1.0
# `rusage_info_v0` read as 64-bit words: 16 bytes of uuid, then user time, system time, idle and
# interrupt wake-ups, page-ins, wired, resident, and `ri_phys_footprint` (what Activity Monitor
# calls Memory), as ragon-rs/supervisor/src/footprint.rs reads it.
RUSAGE_INFO_V0: Final[int] = 0
FOOTPRINT_WORD: Final[int] = 9
# More than any version of the structure.
BUFFER_WORDS: Final[int] = 64


def footprint() -> int | None:
    """This process's physical footprint in bytes; None when it cannot be read (macOS only)."""
    try:
        read = ctypes.CDLL(None).proc_pid_rusage
    except (OSError, AttributeError, TypeError):
        return None
    words = (ctypes.c_uint64 * BUFFER_WORDS)()
    if read(os.getpid(), RUSAGE_INFO_V0, ctypes.byref(words)) != 0:
        return None
    return int(words[FOOTPRINT_WORD])


def watch(
    limit_bytes: int,
    read: Callable[[], int | None] = footprint,
    leave: Callable[[int], object] = os._exit,
    pause: Callable[[float], object] = time.sleep,
) -> None:
    """Looks at the footprint until it is past the cap, then ends the process with status 1."""
    while True:
        used = read()
        # A reading that fails stops nothing.
        if used is not None and used > limit_bytes:
            try:
                sys.stderr.write(
                    f"memory {used // 2**20} MiB is past the {limit_bytes // 2**20} MiB cap; "
                    "stopping\n"
                )
                sys.stderr.flush()
            finally:  # a full log volume must not leave the daemon serving past its cap
                leave(1)
            return
        pause(INTERVAL_SECONDS)


def start(limit_bytes: int) -> None:
    """Watches this process against its cap, in the background.

    Args:
        limit_bytes (int): The cap; 0 for none. Nothing is watched off macOS, where the
            sidecars' own limits are enforced.
    """
    if limit_bytes > 0 and sys.platform.startswith("darwin"):
        threading.Thread(target=watch, args=(limit_bytes,), daemon=True).start()
