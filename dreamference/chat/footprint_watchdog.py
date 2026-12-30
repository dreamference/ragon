"""The memory cap of a Mac sidecar (C3, SG7): macOS does not enforce a resident-set limit, so the
daemon reads its own physical footprint and ends when it is past its cap; launchd starts it again.
"""

from collections.abc import Callable
from typing import Final

LIMIT_OPTION: Final[str] = "--memory-limit-bytes"


def start(limit_bytes: int) -> None:
    """Watches this process against its cap, in the background.

    Args:
        limit_bytes (int): The cap; 0 for none.
    """
