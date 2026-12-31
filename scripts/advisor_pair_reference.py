"""Check an Advisor stage record against its pinned prompt and answer."""

from typing import Any


def compare_record(record: dict[str, Any], expected: dict[str, Any], limit: int) -> None:
    """Require the same prompt, limit, stop reason, output IDs and step digests.

    Args:
        record: The stage output observed during the HTTP request.
        expected: The independently recorded answer for this prompt.
        limit: The generation limit of the reference run.

    Raises:
        ValueError: The stage record differs from the reference.
    """
    fields = {
        "prompt_sha256": expected["render"]["ids_sha256"],
        "n_prompt": expected["render"]["n_tokens"],
        "max_new": limit,
        "end": expected["stop"],
        "ids": expected["ids"],
        "digests": expected["digests"],
    }
    for field, value in fields.items():
        if record.get(field) != value:
            raise ValueError(f"{field} differs from the reference")
    if any(type(token) is not int for token in record["ids"]):
        raise ValueError("invalid output ID")
