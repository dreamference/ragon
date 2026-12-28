"""What one start of the model server prepared for its adapters, handed from step to step."""

from dataclasses import dataclass, field
from pathlib import Path
from typing import IO, Any

from dreamference.vllm_server.adapter_lists import Stamp


@dataclass(frozen=True)
class AdapterStart:
    """The answer of `AdapterServing.prepare()`: one start's, and kept nowhere else.

    The launch line, the gate's list and the hold on the library all come from this value, so
    another start on the same port, in this process or not, changes none of them.

    Attributes:
        adapters: The installed entries the engine is given; empty when it serves the base alone.
        library: The start's library in the gate's own folder; None where the hub is it.
        key: The engine's key, which the gate reads from its file.
        record: The list for the gate, which `AdapterServing.confirm()` writes once the port is this
            start's; None when there is none.
        refused: Whether adapters were to be served and could not be prepared.
        lease: The start's hold on its library, or on its names in the hub, open until
            `AdapterServing.release()`.
        found: The stamp of the one list this start may withdraw: the one it found when it came,
            then the one it wrote. None when there is none, or it was not to be read.
        held: The start file of its port (`adapter_intents.py`), this start's until it is over
            (`AdapterServing.starting()`). None when it could not be locked.
        intent: The same file while it has the gate's list on record: from
            `AdapterServing.announce()` until `conclude()`. None when no list is in question.
    """

    adapters: tuple[dict[str, object], ...] = ()
    library: Path | None = None
    key: str | None = field(default=None, repr=False)
    record: dict[str, Any] | None = field(default=None, repr=False)
    refused: bool = False
    lease: IO[str] | None = field(default=None, repr=False, compare=False)
    found: Stamp | None = field(default=None, repr=False, compare=False)
    held: IO[str] | None = field(default=None, repr=False, compare=False)
    intent: IO[str] | None = field(default=None, repr=False, compare=False)


__all__ = ["AdapterStart"]
