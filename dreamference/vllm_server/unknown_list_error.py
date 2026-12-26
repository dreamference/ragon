"""The third answer to "which adapters does this gate serve": not none, not known."""


class UnknownListError(OSError):
    """A gate's list may be there, but what it names is not known."""


__all__ = ["UnknownListError"]
