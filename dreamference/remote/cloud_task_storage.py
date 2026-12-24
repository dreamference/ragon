"""When a cloud task's trouble is a full disk, and how that is said (tracker #1337)."""

import contextlib
import errno
import shutil
from pathlib import Path
from typing import Final

# Under this much room nothing of a task can be stored, whatever step noticed it.
ROOM_NEEDED: Final[int] = 4 * 1024 * 1024
FULL: Final[frozenset[int]] = frozenset({errno.ENOSPC, errno.EDQUOT})
# What a program says for the same errors; the clone removes what it wrote, and then there is room.
FULL_WORDS: Final[tuple[str, ...]] = ("No space left on device", "Disk quota exceeded")
DISK_FULL: Final[str] = "The primary's disk is full. Make room on it, then start the task again."
NOT_STORED: Final[str] = "The task's result could not be stored on the primary."


class Storage:
    """Tells a full disk from any other failure."""

    @staticmethod
    def full_error(error: BaseException) -> bool:
        """Whether an error means that the disk, or this user's share of it, is full."""
        return isinstance(error, OSError) and error.errno in FULL

    @staticmethod
    def full_text(text: str) -> bool:
        """Whether a program that failed named a full disk."""
        return any(words in text for words in FULL_WORDS)

    @staticmethod
    def full_at(folder: Path) -> bool:
        """Whether the disk that holds `folder` has no room left; a folder not made yet counts."""
        place = next((path for path in (folder, *folder.parents) if path.exists()), None)
        with contextlib.suppress(OSError):
            return place is not None and shutil.disk_usage(place).free < ROOM_NEEDED
        return False
