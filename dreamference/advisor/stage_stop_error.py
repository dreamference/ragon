"""The stage of a pairing that is being removed did not stop."""


class StageStopError(OSError):
    """Nothing was cleared: the pairing and the setup's record stay for a retry."""
