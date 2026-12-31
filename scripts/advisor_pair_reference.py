"""Check an Advisor stage record against its pinned prompt and answer."""

from typing import Any


def compare_record(record: dict[str, Any], expected: dict[str, Any], limit: int) -> None:
    """Require the rendered prompt, generation limit, stop reason and every output ID."""
    fields = {
        "prompt_sha256": expected["render"]["ids_sha256"],
        "n_prompt": expected["render"]["n_tokens"],
        "max_new": limit,
        "end": expected["stop"],
        "ids": expected["ids"],
    }
    for field, value in fields.items():
        if record.get(field) != value:
            raise ValueError(f"{field} differs from the reference")
    if any(type(token) is not int for token in record["ids"]):
        raise ValueError("invalid output ID")
