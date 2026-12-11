"""The tokenizer shape the SigLIP backend expects (NODE_SIDECARS SC7)."""

from typing import Protocol


class TokenIds(Protocol):
    """Has ``encode(text) -> list[int]``."""

    def encode(self, text: str) -> list[int]:
        """Token ids of the text."""
