"""The error of a pick list that could not be read."""


class UnreadListError(Exception):
    """A pick list, or a source of it, could not be read; the message is for the page."""
