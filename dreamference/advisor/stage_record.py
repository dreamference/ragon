"""What one stage runs, as the machines of a setup compare it."""

import json
from collections.abc import Iterable
from dataclasses import asdict, dataclass


@dataclass(frozen=True)
class StageRecord:
    """The engine program's SHA-256, the pinned model manifest's digest and the layers of each stage."""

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

    def matches(self, other: "StageRecord") -> bool:
        """Whether the two are of one setup: the same program, model and split."""
        return (self.build, self.manifest, self.split) == (other.build, other.manifest, other.split)

    @staticmethod
    def complete(records: Iterable["StageRecord | None"]) -> bool:
        """Whether the records are all the stages of one setup, each of them once."""
        found = list(records)
        first = found[0] if found else None
        return (
            first is not None
            and all(each is not None and first.matches(each) for each in found)
            and sorted(each.half for each in found if each)
            == list(range(len(first.split.split("/"))))
        )
