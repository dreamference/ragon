"""The refusal of an action on the Windows stage before anything was done."""


class StageRefusedError(RuntimeError):
    """The registered stage is not this profile's, or no setup of it has finished."""
