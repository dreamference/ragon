"""How long a request is, in tokens, as far as the primary can tell without the model's tokenizer."""

from collections.abc import Mapping
from typing import Final

TEXT_FIELDS: Final[tuple[str, ...]] = (
    "instructions",
    "messages",
    "input",
    "prompt",
    "suffix",
    "tools",
    "functions",
)
# English text and code have three to four bytes in a token. A run of spaces can have any number,
# so white space is left out where the count must not be too high.
MOST_BYTES_PER_TOKEN: Final[int] = 16
USUAL_BYTES_PER_TOKEN: Final[int] = 3
# An image is sent as text, but is no text to the model.
EMBEDDED: Final[str] = "data:"


def request_length(body: Mapping[str, object]) -> tuple[int, int]:
    """Estimate the length of a request.

    Args:
        body: The parsed JSON body.

    Returns:
        The tokens it has at least, and the tokens it may well have. Only the first may refuse a
        request: the engine that gets it counts exactly, and refuses it when it is too long.
    """
    size = dense = 0
    left = [body.get(name) for name in TEXT_FIELDS]
    while left:
        value = left.pop()
        if isinstance(value, str):
            if not value.startswith(EMBEDDED):
                size += len(value.encode("utf-8", "replace"))
                dense += sum(len(word) for word in value.split())
        elif isinstance(value, Mapping):
            left += value.values()
        elif isinstance(value, list):
            left += value
    return dense // MOST_BYTES_PER_TOKEN, size // USUAL_BYTES_PER_TOKEN
