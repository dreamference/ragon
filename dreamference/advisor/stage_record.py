"""What one half of the pair runs, as the two boxes compare it."""

import json
from dataclasses import asdict, dataclass
from typing import Final

HALVES: Final[frozenset[int]] = frozenset({0, 1})


@dataclass(frozen=True)
class StageRecord:
    """The engine program's SHA-256, the pinned model manifest's digest and the layers of each half."""

    half: int
    build: str
    manifest: str
    split: str

    def to_json(self) -> str:
        """The record as one line, for the other box."""
        return json.dumps(asdict(self))

    @classmethod
    def from_json(cls, raw: bytes) -> "StageRecord | None":
        """The other box's record; None when it sent anything else."""
        try:
            data = json.loads(raw)
            record = cls(**data)
        except (ValueError, TypeError):
            return None
        texts = (record.build, record.manifest, record.split)
        named = all(isinstance(text, str) and text for text in texts)
        return record if named and type(record.half) is int else None

    def completes(self, other: "StageRecord | None") -> bool:
        """Whether the two are the two halves of one pair: the same but for the half."""
        return (
            other is not None
            and {self.half, other.half} == HALVES
            and (self.build, self.manifest, self.split)
            == (other.build, other.manifest, other.split)
        )
