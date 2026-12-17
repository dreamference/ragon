"""The refusal of a signing-key rollover step."""


class KeySetError(ValueError):
    """A rollover step that is refused, with the reason a person can read."""
