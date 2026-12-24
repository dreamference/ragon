"""The error of a request that a cloud task's relay does not pass on."""


class RefusedCallError(Exception):
    """A request the relay does not pass on; its argument is the answer's status line."""
