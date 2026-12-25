"""Takes files out of the kernel's file cache, without root and without changing a setting."""

import os
from collections.abc import Iterable
from pathlib import Path


class FileCache:
    """The kernel's cache of file contents, one file at a time."""

    @staticmethod
    def drop(paths: Iterable[Path]) -> int:
        """Asks the kernel to drop each file; other files stay cached.

        `POSIX_FADV_DONTNEED` is advice: pages that are mapped or not yet written stay. A file that is
        missing or not readable, and a system without the call, are skipped.

        Args:
            paths: The files.

        Returns:
            int: The size in bytes of the files that the kernel was asked for.
        """
        asked = 0
        for path in paths:
            try:
                if not path.is_file():
                    continue
                size = path.stat().st_size
                handle = os.open(path, os.O_RDONLY)
            except OSError:
                continue
            try:
                os.posix_fadvise(handle, 0, 0, os.POSIX_FADV_DONTNEED)  # length 0: to the end
                asked += size
            except (OSError, AttributeError):
                pass
            finally:
                os.close(handle)
        return asked
