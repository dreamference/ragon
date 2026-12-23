"""The link probe of a build without the advisor engine."""

from dreamference.advisor import LinkReading
from dreamference.cli.advisor_unavailable_source import UNAVAILABLE


class AdvisorUnavailableProbe:
    """Refuses to measure with a clear line."""

    def measure(self, peer: str) -> LinkReading:
        """Refuses."""
        raise RuntimeError(UNAVAILABLE)
