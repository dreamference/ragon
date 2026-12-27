"""What a machine gives back before a stage of the advisor starts (tracker #2897, #535).

The stage checks the available memory when it starts and refuses when too little is there. Three
things hold memory back that nobody uses any more:

- The kernel raises its low watermark while memory is fragmented and takes the raise back only when it
  next reclaims memory. An idle machine can keep it for hours. 4,520 MiB were seen, and they lowered the
  available memory by about 9,000 MiB.
- The kernel's fixed reserve keeps such a raise after it is over when a program read
  `vm.lowmem_reserve_ratio` meanwhile, as `sysctl -a` does: the kernel works the reserve out at each read of
  that value, with the raise of the moment in it. 4,519 MiB were seen. One more read gives them back.
- The files of the normal model stay in the file cache after its server has stopped: about 20 GB.

No step needs root or changes a kernel setting.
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
RESERVE_RATIO = Path("/proc/sys/vm/lowmem_reserve_ratio")  # only ever read; replaceable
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
# A raise can come back just before the ratio is read; the read then has to be done again, once.
RESERVE_READS: Final[int] = 2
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
        """Ends a leftover raise, in the reserve too, and drops the normal model's files.

        No failure of it stops a start.

        Args:
            say: Takes one line that says what was given back; not called when that is nothing.

        Returns:
            str: What to do about memory that the kernel still holds back; "" when there is none.
        """
        done = []
        raised = self._zones()[0]
        left = raised
        if raised > RAISE_LIMIT:  # first: with more memory free, more has to be read
            began = time.monotonic()
            with contextlib.suppress(OSError):
                self._end_raise(raised, RAISE_LIMIT)
            left = self._zones()[0]
            done.append(
                f"the kernel's raised low watermark went from {raised // MIB} to {left // MIB} MiB "
                f"in {time.monotonic() - began:.1f} s"
            )
        kept = held = self._held()
        if held > RAISE_LIMIT and left <= RAISE_LIMIT:  # a raise that stays would go into it again
            self._renew_reserve()
            left, held = self._zones()[0], self._held()
            if kept - held >= MIB:
                done.append(
                    f"the kernel's fixed reserve gave back {(kept - held) // MIB} MiB "
                    "that it had kept from an earlier raise"
                )
        dropped = self._drop_normal_model()
        if dropped >= MIB:
            done.append(f"{dropped // MIB} MiB of the normal model's files left the file cache")
        if done:
            say(f"Memory given back before the start: {'; '.join(done)}.")
        holds = {"a raised low watermark": left, "a fixed reserve that kept an earlier raise": held}
        holds = {what: size for what, size in holds.items() if size > RAISE_LIMIT}
        if not holds:
            return ""
        return (
            f"The kernel still holds {sum(holds.values()) // MIB} MiB of this machine's memory back for now "
            f"({' and '.join(holds)}). A restart of the machine ends that; then run "
            "`ragon-admin advisor setup` again."
        )

    def _zones(self) -> tuple[int, int, int, int]:
        """What the kernel's list of zones says, in bytes; zeros when it is unreadable.

        Returns:
            tuple: The raise, the free memory above the low watermarks, the low watermarks with the raise
                in them, and the fixed reserve as the kernel works it out while no raise is up.
        """
        raised = above = lows = reserve = free = boost = high = managed = 0
        try:
            for words in map(str.split, self.zoneinfo.read_text(encoding="ascii").splitlines()):
                if words[:2] == ["pages", "free"]:
                    free = int(words[2])
                elif words[:1] == ["boost"]:
                    boost = int(words[1])
                    raised += boost
                elif words[:1] == ["low"]:  # the raise is in it, as in the high one
                    lows += int(words[1])
                    above += max(0, free - int(words[1]))
                elif words[:1] == ["high"]:
                    high = int(words[1]) - boost
                elif words[:1] == ["managed"]:
                    managed = int(words[1])
                elif words[:1] == ["protection:"]:  # "(0, 0, 9, 9)", a zone's last line
                    most = max(int(word.strip("(),")) for word in words[1:])
                    reserve += min(managed, most + high)
        except (OSError, ValueError, IndexError):
            return 0, 0, 0, 0
        page = os.sysconf("SC_PAGE_SIZE")
        return raised * page, above * page, lows * page, reserve * page

    def _held(self) -> int:
        """How much more than it should the fixed reserve holds, in bytes; 0 when that cannot be told.

        The kernel prints no figure for the reserve, but its available memory is a sum that it is taken
        off: free memory, and what of the file cache and of the reclaimable memory is above the low
        watermarks or their half. On a real machine this gave 4,517 of the 4,519 MiB that were held.
        """
        _, _, lows, reserve = self._zones()
        counters = self._counters()
        try:
            files = counters["Active(file):"] + counters["Inactive(file):"]
            reclaimable = counters["KReclaimable:"]
            free, available = counters["MemFree:"], counters["MemAvailable:"]
        except KeyError:
            return 0
        if not reserve or not available:  # the kernel prints 0 for a sum below 0
            return 0
        usable = sum(size - min(size // 2, lows) for size in (files, reclaimable))
        return max(0, free + usable - available - reserve)

    def _renew_reserve(self) -> None:
        """Lets the kernel work its fixed reserve out again, by a read of the ratio with no raise up.

        A read during a raise puts that raise into the reserve, so any raise goes first, a small one too,
        and a raise that stays means no read.
        """
        for _ in range(RESERVE_READS):
            if self._held() <= RAISE_LIMIT:
                return
            try:
                if raised := self._zones()[0]:
                    self._end_raise(raised, 0)
                if self._zones()[0]:
                    return
                RESERVE_RATIO.read_bytes()
            except OSError:
                return

    def _end_raise(self, raised: int, until: int) -> None:
        """Makes the kernel reclaim memory, which ends the raise; done once it is down to `until`.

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
            while raised > until and time.monotonic() < end and self._enough():
                if read >= most:  # the kernel had its reason to reclaim; it needs a moment
                    time.sleep(POLL_S)
                else:
                    read += os.preadv(empty.fileno(), [buffer], read)
                    end = min(end, time.monotonic() + SETTLE_S) if read >= most else end
                raised, above, _, _ = self._zones()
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
        return cls._counters().get("MemAvailable:", 0) >= AVAILABLE_FLOOR

    @classmethod
    def _cached(cls) -> int:
        return cls._counters().get("Cached:", 0)

    @staticmethod
    def _counters() -> dict[str, int]:
        """The kernel's memory counters in bytes, by name with the colon; empty when unreadable."""
        try:
            lines = [line.split() for line in MEMINFO.read_text(encoding="ascii").splitlines()]
            return {words[0]: int(words[1]) * 1024 for words in lines if words[2:] == ["kB"]}
        except (OSError, ValueError):
            return {}
