"""A caller of the embedding service that hung up."""


class CallerGoneError(Exception):
    """The caller hung up before its answer was ready."""
