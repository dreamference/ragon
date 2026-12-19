"""The link measure between the two advisor boxes (ruling 39: Wi-Fi allowed, a bad link refused)."""

from dataclasses import dataclass
from typing import Final, Protocol

MAX_RTT_MS: Final[float] = 30.0
MIN_MBIT_S: Final[float] = 300.0


@dataclass(frozen=True)
class LinkReading:
    """One measurement: round trip in ms, throughput in Mbit/s."""

    rtt_ms: float
    mbit_s: float


class LinkProbe(Protocol):
    """Measures a link."""

    def measure(self, peer: str) -> LinkReading:
        """Measures the link to `peer`."""


class LinkMeasure:
    """Decides whether a reading is good enough for a stage-to-stage link."""

    @staticmethod
    def refusal(reading: LinkReading) -> str | None:
        """The reason a link is refused, or None when it is good enough."""
        if reading.rtt_ms > MAX_RTT_MS:
            return f"round trip {reading.rtt_ms:.0f} ms is above {MAX_RTT_MS:.0f} ms"
        if reading.mbit_s < MIN_MBIT_S:
            return f"throughput {reading.mbit_s:.0f} Mbit/s is below {MIN_MBIT_S:.0f} Mbit/s"
        return None
