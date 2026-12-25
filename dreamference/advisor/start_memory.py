"""What a machine gives back before a stage of the advisor starts (tracker #2897, #535).

The stage checks the available memory when it starts and refuses when too little is there. Two things
hold memory back that nobody uses any more:

- The kernel raises its low watermark while memory is fragmented and takes the raise back only when it
  next reclaims memory. An idle machine can keep it for hours. 4,520 MiB were seen, and they lowered the
  available memory by about 9,000 MiB.
- The files of the normal model stay in the file cache after its server has stopped: about 20 GB.

Neither step needs root or changes a kernel setting.
"""

import contextlib
import os
import tempfile
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

ZONEINFO = Path("/proc/zoneinfo")  # replaceable
MEMINFO = Path("/proc/meminfo")  # replaceable
MIB: Final[int] = 1 << 20
# A smaller raise stays. It lowers the available memory by at most twice its size, so 1,024 MiB of the
# 1,506 MiB that the fuller half has to spare at its start. 136 MiB were seen on a machine at rest.
RAISE_LIMIT: Final[int] = 512 * MIB
# Read beyond the point where the kernel starts to reclaim, so that it has begun before the read ends.
READ_MARGIN: Final[int] = 2048 * MIB
READ_STEP: Final[int] = 64 * MIB
# No read below this much available memory: twice the 8,192 MiB that a running stage leaves free. The read
# itself lowers it, and a server that still runs here must not be ended for it. No half fits by then anyway.
AVAILABLE_FLOOR: Final[int] = 16384 * MIB
READ_LIMIT_S = 30.0  # for about 90 GB, all that is free when no server runs; replaceable
SETTLE_S = 5.0  # a kernel that reclaims takes the raise back in 1 to 2 seconds; replaceable
POLL_S: Final[float] = 0.05
MAIN_ROLE: Final[str] = "main"


class StartMemory:
    """Runs before every process that loads a half of the advisor model."""

    def __init__(self, scratch: Path, zoneinfo: Path | None = None) -> None:
        """Binds a folder on a disk for a file without content, and the kernel's list of zones."""
        self.scratch = scratch
        self.zoneinfo = zoneinfo or ZONEINFO

    def give_back(self, say: Callable[[str], object]) -> str:
        """Ends a leftover raise and drops the normal model's files; no failure of it stops a start.

        Args:
            say: Takes one line that says what was given back; not called when that is nothing.

        Returns:
            str: What to do about a raise that stays; "" when there is none.
        """
        done = []
        raised = self._zones()[0]
        left = raised
        if raised > RAISE_LIMIT:  # first: with more memory free, more has to be read
            began = time.monotonic()
            with contextlib.suppress(OSError):
                self._end_raise(raised)
            left = self._zones()[0]
            done.append(
                f"the kernel's raised low watermark went from {raised // MIB} to {left // MIB} MiB "
                f"in {time.monotonic() - began:.1f} s"
            )
        dropped = self._drop_normal_model()
        if dropped >= MIB:
            done.append(f"{dropped // MIB} MiB of the normal model's files left the file cache")
        if done:
            say(f"Memory given back before the start: {'; '.join(done)}.")
        if left <= RAISE_LIMIT:
            return ""
        return (
            f"The kernel still holds {left // MIB} MiB of this machine's memory back for now (a raised low "
            "watermark). A restart of the machine ends that; then run `ragon-admin advisor setup` again."
        )

    def _zones(self) -> tuple[int, int]:
        """The raise, and the free memory above the low watermarks, in bytes; (0, 0) when unreadable."""
        raised = above = free = 0
        try:
            for words in map(str.split, self.zoneinfo.read_text(encoding="ascii").splitlines()):
                if words[:2] == ["pages", "free"]:
                    free = int(words[2])
                elif words[:1] == ["boost"]:
                    raised += int(words[1])
                elif words[:1] == ["low"]:  # the kernel prints it with the raise in it
                    above += max(0, free - int(words[1]))
        except (OSError, ValueError, IndexError):
            return 0, 0
        page = os.sysconf("SC_PAGE_SIZE")
        return raised * page, above * page

    def _end_raise(self, raised: int) -> None:
        """Makes the kernel reclaim memory, which ends the raise.

        It starts to reclaim once free memory is down to the low watermark, so the smallest read that
        does it is the free memory above that. The file has a size and no content: its pages fill the
        cache without a disk read, about 15 GB in a second, and they leave it when the file is closed.
        Until then the available memory is lower by up to the low watermark, hence the floor.

        Raises:
            OSError: The folder takes no such file.
        """
        most, read = self._zones()[1] + READ_MARGIN, 0
        end = time.monotonic() + READ_LIMIT_S
        buffer = bytearray(READ_STEP)
        with tempfile.TemporaryFile(dir=self.scratch) as empty:
            os.ftruncate(empty.fileno(), most)
            while raised > RAISE_LIMIT and time.monotonic() < end and self._enough():
                if read >= most:  # the kernel had its reason to reclaim; it needs a moment
                    time.sleep(POLL_S)
                else:
                    read += os.preadv(empty.fileno(), [buffer], read)
                    end = min(end, time.monotonic() + SETTLE_S) if read >= most else end
                raised, above = self._zones()
                most = min(most, read + above + READ_MARGIN)  # others take memory too

    @classmethod
    def _drop_normal_model(cls) -> int:
        """Drops the weight files of the normal model; how much the file cache shrank, in bytes."""
        from dreamference.hardware.file_cache import FileCache

        files = cls._normal_model_files()
        before = cls._cached() if files else 0
        FileCache.drop(files)
        return max(0, before - cls._cached()) if files else 0

    @staticmethod
    def _normal_model_files() -> list[Path]:
        """The weight files of every model on this disk that a normal server can serve.

        No server runs that could say which one it was. The advisor's own files are in its own folder.
        """
        from dreamference.hardware import ModelDownloader, ModelMatrixRegistry

        files: list[Path] = []
        for key in ModelMatrixRegistry.MATRIX:
            if ModelMatrixRegistry.role_of(key) != MAIN_ROLE or ModelMatrixRegistry.is_diffusion(
                key
            ):
                continue
            with contextlib.suppress(OSError, ValueError, KeyError):
                snapshot = ModelDownloader.get_model_snapshot_dir(key)
                files += sorted(snapshot.glob("*.safetensors")) if snapshot else []
        return files

    @classmethod
    def _enough(cls) -> bool:
        return cls._meminfo("MemAvailable:") >= AVAILABLE_FLOOR

    @classmethod
    def _cached(cls) -> int:
        return cls._meminfo("Cached:")

    @staticmethod
    def _meminfo(name: str) -> int:
        """One line of the kernel's memory counters in bytes; 0 when it cannot be read."""
        try:
            for line in MEMINFO.read_text(encoding="ascii").splitlines():
                if line.startswith(name):
                    return int(line.split()[1]) * 1024
        except (OSError, ValueError, IndexError):
            pass
        return 0
