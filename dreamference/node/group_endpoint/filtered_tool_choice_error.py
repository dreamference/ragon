"""Error raised when FrontDoor cannot forward the selected tool."""


class FilteredToolChoiceError(ValueError):
    """The request explicitly selects a tool that cannot be sent to a node."""
