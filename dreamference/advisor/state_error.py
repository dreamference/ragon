"""The state file is damaged."""


class AdvisorStateError(RuntimeError):
    """The state file exists but is not a valid state."""
