"""A stage runs here, and nothing shows whether the pairing that is being removed is its own."""

from dreamference.advisor.stage_stop_error import StageStopError


class StageUnprovenError(StageStopError):
    """Repeating the removal does not help by itself; the message says what does."""

    def __init__(self) -> None:
        """Says how the removal is finished, on the node that keeps the stage."""
        super().__init__(
            "The pairing was kept, because the Advisor stage on this node has no matching record of "
            "the node it was set up with: run `ragon-admin advisor remove` on this node, then "
            "unpair again."
        )
