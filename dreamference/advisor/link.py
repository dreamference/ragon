"""The link measure between the two advisor boxes (ruling 39: Wi-Fi allowed, a bad link refused)."""

from typing import Final

from dreamference.advisor.link_reading import LinkReading

MAX_RTT_MS: Final[float] = 30.0
MIN_MBIT_S: Final[float] = 300.0


class LinkMeasure:
    """Decides whether a reading is good enough for a stage-to-stage link."""

    @staticmethod
    def refusal(reading: LinkReading) -> str | None:
        """The reason a link is refused, or None when it is good enough."""
        if not 0 <= reading.rtt_ms <= MAX_RTT_MS:
            return f"round trip {reading.rtt_ms:.0f} ms is above {MAX_RTT_MS:.0f} ms"
        if not reading.mbit_s >= MIN_MBIT_S:
            return f"throughput {reading.mbit_s:.0f} Mbit/s is below {MIN_MBIT_S:.0f} Mbit/s"
        return None
