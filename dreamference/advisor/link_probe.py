"""The seam that measures a link."""

from typing import Protocol

from dreamference.advisor.link_reading import LinkReading


class LinkProbe(Protocol):
    """Measures a link."""

    def measure(self, peer: str) -> LinkReading:
        """Measures the link to `peer`."""
