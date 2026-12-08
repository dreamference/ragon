"""Gives a `tokenizers.Tokenizer` the ``encode -> ids`` shape the SigLIP backend expects (NODE_SIDECARS SC7)."""

from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from tokenizers import Tokenizer


class TokenizerAdapter:
    """Gives a `tokenizers.Tokenizer` the ``encode -> ids`` shape the backend expects."""

    def __init__(self, tokenizer: "Tokenizer"):
        """Wraps the loaded tokenizer."""
        self.tokenizer = tokenizer

    def encode(self, text: str) -> list[int]:
        """Token ids of the text."""
        return list(self.tokenizer.encode(text).ids)
