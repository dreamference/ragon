"""The model of the embedding service, as the service sees it."""

from typing import Protocol


class Embedder(Protocol):
    """What the service needs of a model."""

    def tokens(self, text: str) -> list[int]:
        """The text's tokens, the model's own marks included."""

    def vector(self, tokens: list[int]) -> list[float]:
        """The embedding of one text."""
