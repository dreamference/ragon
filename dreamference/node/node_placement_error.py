"""The error provisioning raises for what the gate would not accept."""


class PlacementRefusedError(ValueError):
    """What was given cannot become a placement file the gate would accept."""
