"""What one stage runs, as the machines of a setup compare it."""

import json
from collections.abc import Iterable
from dataclasses import asdict, dataclass, replace

from dreamference.advisor.stage_layout import EIGHT_BIT


@dataclass(frozen=True)
class StageRecord:
    """The engine program's SHA-256, the pinned manifest's digest, the layers of each stage, the drafts, the weights.

    `draft` is the drafted tokens a step, and `weights` the form of the weights ("" for 16-bit). A stage
    says each only when it is on: a program of before that setting takes the record of one without it,
    and refuses the other.
    """

    half: int
    build: str
    manifest: str
    split: str
    draft: int = 0
    weights: str = ""

    def to_json(self) -> str:
        """The record as one line, for the other box."""
        said = asdict(self)
        for setting in ("draft", "weights"):
            if not said[setting]:
                del said[setting]
        return json.dumps(said)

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
        whole = type(record.half) is int and type(record.draft) is int
        return record if named and whole and record.weights in ("", EIGHT_BIT) else None

    def matches(self, other: "StageRecord") -> bool:
        """Whether the two are of one setup: the same program, model, split, drafts and weights."""
        return replace(self, half=other.half) == other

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
