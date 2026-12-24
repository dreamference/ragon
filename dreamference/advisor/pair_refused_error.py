"""Raised when the advisor pair will not trust a box."""


class PairRefusedError(RuntimeError):
    """The peer is not paired, or its host key is not pinned."""
