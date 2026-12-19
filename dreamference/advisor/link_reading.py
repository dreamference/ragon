"""One measurement of the link between the two advisor boxes."""

from dataclasses import dataclass


@dataclass(frozen=True)
class LinkReading:
    """One measurement: round trip in ms, throughput in Mbit/s."""

    rtt_ms: float
    mbit_s: float
