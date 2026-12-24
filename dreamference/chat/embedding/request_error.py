"""A request that the embedding service refuses."""

from .limits import BAD_REQUEST


class RequestError(Exception):
    """A refusal with its status."""

    def __init__(self, sentence: str, status: int = BAD_REQUEST) -> None:
        """Keeps the status beside the sentence."""
        super().__init__(sentence)
        self.status = status
