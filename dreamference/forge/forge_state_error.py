"""The error of a forge state file that is there but cannot be read."""


class ForgeStateError(OSError):
    """The state file is there but does not say which role this node has."""
