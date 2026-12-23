"""What each API key used, per day, counted by the gate (RAGON_CLAUDE_API §8, CL-47).

Copied beside `model_gate_service.py` into the gate's container (standard library only). The gate
counts the requests it passes to the engine and the tokens the engine reports for them, on the
Messages, chat and Responses routes alike, while `[features] claude_api` is on. The counts are one
file in the gate's writable folder: they never leave the node, and name a key by its reference in
the account store, never by the key or its hash.
"""

import asyncio
import contextlib
import json
import os
import re
import time
from pathlib import Path
from typing import Any, Final

FOLDER: Final[str] = "runtime"
FILE: Final[str] = "key-usage.json"
DAYS_KEPT: Final[int] = 90
SECONDS_A_DAY: Final[int] = 86400
# The file is written this long after a count, with every count of that time.
SAVE_AFTER_S: Final[float] = 1.0
DAY: Final[re.Pattern[str]] = re.compile(r"\d{4}-\d\d-\d\d")
KEY_REFERENCE: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
REQUESTS: Final[str] = "requests"
INPUT: Final[str] = "input_tokens"
OUTPUT: Final[str] = "output_tokens"
COUNTS: Final[tuple[str, ...]] = (REQUESTS, INPUT, OUTPUT)
# The engine's names on the chat route, and on the Responses route.
NAMES: Final[tuple[tuple[str, tuple[str, str]], ...]] = (
    (INPUT, ("prompt_tokens", "input_tokens")),
    (OUTPUT, ("completion_tokens", "output_tokens")),
)

Days = dict[str, dict[str, dict[str, int]]]


class ModelGateKeyUsage:
    """The counts of one gate, and the reading of them by the node."""

    def __init__(self, state_dir: str) -> None:
        """Takes up the counts an earlier gate left.

        Args:
            state_dir: The gate's state folder.
        """
        self.path = Path(state_dir) / FOLDER / FILE
        self.days = self.read(self.path)
        self.saving: asyncio.Task[None] | None = None
        self.changed = False

    # -- counting ------------------------------------------------------------------------------

    @classmethod
    def day(cls, ago: int = 0) -> str:
        """A UTC day, `YYYY-MM-DD`: today, or some days ago."""
        return time.strftime("%Y-%m-%d", time.gmtime(time.time() - ago * SECONDS_A_DAY))

    def add(self, key: str, usage: dict[str, Any] | None, requests: int = 1) -> None:
        """Counts an answer of the engine for a key, and has the file written soon.

        Args:
            key: The key's reference.
            usage: The engine's usage object; None when its answer had none.
            requests: How many requests this counts as: 0 for a later answer of the same one.
        """
        row = self.days.setdefault(self.day(), {}).setdefault(key, dict.fromkeys(COUNTS, 0))
        row[REQUESTS] += requests
        for name, given in NAMES:
            values = ((usage or {}).get(one) for one in given)
            row[name] += next((v for v in values if type(v) is int and v >= 0), 0)
        self.changed = True
        if self.saving is None or self.saving.done():
            self.saving = asyncio.ensure_future(self.save_soon())

    async def save_soon(self) -> None:
        """Writes the counts once a moment has passed, and again while more come."""
        while self.changed:
            await asyncio.sleep(SAVE_AFTER_S)
            self.changed = False
            kept = self.day(DAYS_KEPT)
            self.days = {day: rows for day, rows in self.days.items() if day > kept}
            # Encoded here, so that no count changes it meanwhile; the slow write is a thread's.
            text = json.dumps({"days": self.days}, separators=(",", ":"))
            with contextlib.suppress(OSError):
                await asyncio.to_thread(self.write, self.path, text)

    @classmethod
    def write(cls, path: Path, text: str) -> None:
        """Puts the file in place whole, for this user only."""
        staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        with os.fdopen(os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as out:
            out.write(text)
        staging.replace(path)

    # -- reading -------------------------------------------------------------------------------

    @classmethod
    def read(cls, path: Path) -> Days:
        """The counts of a file: by day, then by key reference. What is not a count is left out."""
        try:
            record = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError, RecursionError):
            return {}
        days = record.get("days") if isinstance(record, dict) else None
        found: Days = {}
        for day, rows in days.items() if isinstance(days, dict) else ():
            if not DAY.fullmatch(day) or not isinstance(rows, dict):
                continue
            for key, row in rows.items():
                given = row if isinstance(row, dict) else {}
                counts = {n: v for n in COUNTS if type(v := given.get(n)) is int and v >= 0}
                if KEY_REFERENCE.fullmatch(key) and len(counts) == len(COUNTS):
                    found.setdefault(day, {})[key] = counts
        return found

    @classmethod
    def of_node(cls, days: int = 30) -> dict[str, list[dict[str, Any]]]:
        """Each key's counts on this node in the last days: `day` and the counts, oldest first."""
        from dreamference.vllm_server.model_gate import GATE_DIR

        since = cls.day(max(days, 1))
        found: dict[str, list[dict[str, Any]]] = {}
        for day, rows in sorted(cls.read(GATE_DIR / FOLDER / FILE).items()):
            for key, row in rows.items() if day > since else ():
                found.setdefault(key, []).append({"day": day, **row})
        return found
