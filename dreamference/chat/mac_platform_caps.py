"""The memory caps of one platform entry of the model registry (SIDECARS M1, C3)."""

from dataclasses import dataclass
from typing import Final

from dreamference.chat import searxng_macos, speech_native
from dreamference.chat.mac_cap_error import CapError

SEARXNG: Final[str] = "searxng"
IMAGES: Final[str] = "images"
SPEECH: Final[str] = "speech"
SIDECAR_NAMES: Final[tuple[str, ...]] = (SEARXNG, IMAGES, SPEECH)
GIB: Final[int] = 1024**3
DEFAULT_CAPS: Final[dict[str, int]] = {
    SEARXNG: searxng_macos.MEMORY_LIMIT_BYTES,
    IMAGES: 2 * GIB,
    SPEECH: speech_native.DEFAULT_MEMORY_LIMIT_BYTES,
}
# A registry entry above this is refused: a cap that large is no cap on a 16 GB node.
MAX_CAP_BYTES: Final[int] = 16 * GIB
DARWIN: Final[str] = "darwin"


@dataclass(frozen=True)
class PlatformCaps:
    """The memory caps of one platform entry of the model registry (C3)."""

    limits: dict[str, int]

    @classmethod
    def parse(cls, entry: object) -> "PlatformCaps":
        """Reads `{"platform": "darwin", "sidecar_memory_bytes": {name: bytes}}`.

        Args:
            entry (object): The decoded registry entry; `None` or an entry without caps gives the
                built-in defaults (the registry may be older than this node).

        Returns:
            PlatformCaps: A cap for each of the three sidecars.

        Raises:
            CapError: The entry is for another platform, is not an object, names an unknown
                sidecar, or a cap is not an integer in (0, 16 GiB] (booleans included).
        """
        limits = dict(DEFAULT_CAPS)
        if entry is None:
            return cls(limits)
        if not isinstance(entry, dict):
            raise CapError("the platform entry is not an object")
        if entry.get("platform", DARWIN) != DARWIN:
            raise CapError(f"the platform entry is for {entry.get('platform')!r}, not {DARWIN}")
        caps = entry.get("sidecar_memory_bytes")
        if caps is None:
            return cls(limits)
        if not isinstance(caps, dict):
            raise CapError("sidecar_memory_bytes is not an object")
        for name, value in caps.items():
            if name not in SIDECAR_NAMES:
                raise CapError(f"unknown sidecar {name!r}")
            if (
                isinstance(value, bool)
                or not isinstance(value, int)
                or not 0 < value <= MAX_CAP_BYTES
            ):
                raise CapError(f"the cap of {name} must be an integer in (0, {MAX_CAP_BYTES}]")
            limits[name] = value
        return cls(limits)

    @property
    def total(self) -> int:
        """The sum the engine's budget gives up at `server start` (C3)."""
        return sum(self.limits.values())
