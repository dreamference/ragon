"""What one process of a cloud task did."""

from dataclasses import dataclass


@dataclass
class Result:
    """What one process did."""

    code: int
    out: str = ""
    err: str = ""
