"""How many requests a node runs at once, per hardware tier (specs/DREAMFERENCE_FRONTDOOR.md §2.4.1, C(n)).

The one table of these caps. A tier's cap is the largest number of sessions that `scripts/measure_seats.py`
found above the speed floor. The script's record of that tier is `docs/dev/seats/<tier>.json`, and
`tests/test_seat_caps.py` compares the two. Until a tier has a record, its cap is what its recipe runs
at once (OP17). The start of the model server hands the cap to the gate (`ModelGate.write_served`).
"""

from collections.abc import Mapping
from types import MappingProxyType
from typing import Final

from dreamference.hardware.gpu_platform import (
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
    TIER_ENTRY,
    TIER_FULL,
    current_platform,
    read_strix_memory,
    strix_memory_verdict,
)

# An engine that fits fewer, as on a small Strix Halo, says so itself, and the lower number counts.
SEAT_CAPS: Final[Mapping[str, int]] = MappingProxyType(
    {
        PLATFORM_GB10: 8,
        f"{PLATFORM_STRIX_HALO_LINUX}-{TIER_FULL}": 8,
        f"{PLATFORM_STRIX_HALO_LINUX}-{TIER_ENTRY}": 8,
    }
)


class SeatCaps:
    """Reads the table for this machine."""

    @classmethod
    def tier(cls) -> str | None:
        """Returns this machine's hardware tier, a key of `SEAT_CAPS`; None when it has none."""
        try:
            platform = current_platform()
        except ValueError:  # the environment names a platform that does not exist
            return None
        if platform != PLATFORM_STRIX_HALO_LINUX:
            return platform
        size, _ = strix_memory_verdict(read_strix_memory())
        return None if size is None else f"{platform}-{size}"

    @classmethod
    def here(cls) -> int | None:
        """Returns this machine's cap; None when the table has none for it."""
        return SEAT_CAPS.get(cls.tier() or "")


__all__ = ["SEAT_CAPS", "SeatCaps"]
