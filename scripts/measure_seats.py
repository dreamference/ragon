"""How fast this machine is with 1, 2, 4, 6, 8 and 12 parallel sessions, for its cap in the node pool.

specs/DREAMFERENCE_FRONTDOOR.md §2.4.1 and M4. Every number is measured, and the slowest session's
speed counts. With `--floor` the record names a cap too: the last number before the first one whose
slowest session is under the floor. When one session alone is under it, there is no cap. The engine
must run that many sessions at once; the record names the numbers that it does not (start it with
more `--sessions` and a larger batch for them). Each session has a history of its own, which the
engine holds before the clock starts, and all of them then write an answer at the same time. Only
the time in which every session writes counts. The engine lists every token it sends, with its
probability; that costs it a little, so a speed is rather low than high. The answers are the ones of
`scripts/decode_speed.py` and are checked as there: a wrong answer ends the measurement.

Run it on the machine itself, against the engine's own port, with no other work on the machine:

    python3 scripts/measure_seats.py [--host http://localhost:18000] [--runs 3] [--history 16000] \
        [--floor TOKENS_PER_SECOND] [--build ENGINE_BUILD --out docs/dev/seats]

`--out` writes the tier's record, `<tier>.json`. When it has a cap, put its `seats` into the table in
`dreamference/hardware/seat_caps.py`; `tests/test_seat_caps.py` fails until both agree. A record
without a floor changes no cap.
"""

from __future__ import annotations

import argparse
import json
import math
import re
import statistics
import sys
import threading
import time
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Final

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT), str(ROOT / "scripts")]

import decode_speed  # noqa: E402 - this script's own folder

from dreamference import __version__  # noqa: E402 - the checkout this script is in
from dreamference.hardware.seat_caps import SeatCaps  # noqa: E402

HIGHEST: Final[str] = "highest measured"
LEVELS: Final[tuple[int, ...]] = (1, 2, 4, 6, 8, 12)
KINDS: Final[tuple[str, ...]] = tuple(decode_speed.PROMPTS)
# Room for the 400 words that `decode_speed` asks of the prose; the same for all, so that they end late.
ANSWER_TOKENS: Final[int] = decode_speed.PROSE_MAX_TOKENS
# An estimate: the record names the length that the engine counted.
SENTENCE: Final[str] = "Shelf {number} of the store holds a box with the label item{number}.\n"
SENTENCE_TOKENS: Final[int] = 14
GAUGE: Final[re.Pattern[str]] = re.compile(r"^([a-z_]+:[a-z_]+)(?:\{.*\})? ([0-9.eE+-]+)$", re.M)
BUSY: Final[tuple[str, ...]] = ("sglang:num_running_reqs", "sglang:num_queue_reqs")
# At most `batch` sessions write at once; more than that wait, and would measure the wait.
ROOM: Final[tuple[str, ...]] = ("ragon:sessions", "ragon:batch")
ANSWER_S: Final[float] = 1800.0
# The engine's gauges can still name a request that has just ended.
IDLE_LOOKS: Final[int] = 5
IDLE_LOOK_S: Final[float] = 0.3


class MeasureError(Exception):
    """The measurement cannot start, or a run of it says nothing about the speed."""


def say(line: str) -> None:
    """Writes a line at once: a measurement takes long, and somebody watches it."""
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


class Session:
    """One conversation: its history, which the engine holds, and the answer that is timed."""

    def __init__(self, host: str, model: str, number: int, history: int) -> None:
        """Set up.

        Args:
            host: The engine's address.
            model: The model's id.
            number: The session's place in the level, from 0; it picks the kind of answer.
            history: The length of the history in tokens, about.
        """
        self.host, self.model = host, model
        self.kind = KINDS[number % len(KINDS)]
        lines = [f"Conversation {uuid.uuid4().hex}.\n"]
        lines += [SENTENCE.format(number=n) for n in range(history // SENTENCE_TOKENS)]
        lines.append("Reply with the word yes.")
        self.messages = [{"role": "user", "content": "".join(lines)}]
        self.sent: list[tuple[float, int]] = []  # when, and how many tokens
        self.tokens = self.prompt_tokens = 0

    def warm(self) -> None:
        """Has the engine compute the history, so that the timed answer starts at once."""
        text = self.ask(8)
        self.messages += [
            {"role": "assistant", "content": text or "yes"},
            {"role": "user", "content": decode_speed.PROMPTS[self.kind]},
        ]

    def answer(self, together: threading.Barrier) -> None:
        """Writes the timed answer, with all the others, and checks it.

        Raises:
            MeasureError: The answer is wrong.
        """
        together.wait(ANSWER_S)
        text = self.ask(ANSWER_TOKENS)
        right, why = decode_speed.correct(self.kind, text)
        if not right:
            raise MeasureError(f"a wrong {self.kind} answer: {why}")

    def ask(self, max_tokens: int) -> str:
        """Sends the conversation, and keeps when the tokens of the answer came."""
        body = {
            "model": self.model,
            "messages": self.messages,
            "max_tokens": max_tokens,
            "temperature": 0,
            "stream": True,
            "stream_options": {"include_usage": True},
            "logprobs": True,
            "chat_template_kwargs": {"enable_thinking": False},
        }
        request = urllib.request.Request(
            f"{self.host}/v1/chat/completions",
            data=json.dumps(body).encode(),
            headers={"Content-Type": "application/json"},
        )
        self.sent, text, usage = [], [], {}
        with urllib.request.urlopen(request, timeout=ANSWER_S) as response:
            for raw in response:
                chunk, piece = decode_speed._sse_line(raw)
                usage = (chunk or {}).get("usage") or usage
                text.append(piece)
                if count := self.produced(chunk):
                    self.sent.append((time.monotonic(), count))
        self.tokens = int(usage.get("completion_tokens") or 0)
        self.prompt_tokens = int(usage.get("prompt_tokens") or 0)
        counted = sum(count for _, count in self.sent)
        if not counted or counted != self.tokens:
            raise MeasureError(f"{counted} tokens came for an answer of {self.tokens}")
        return "".join(text)

    @staticmethod
    def produced(chunk: dict[str, Any] | None) -> int:
        """Returns how many tokens the engine produced since the chunk before.

        The engine lists each token once with its probability, also one whose text comes later.
        """
        choices = (chunk or {}).get("choices") or []
        return sum(len((one.get("logprobs") or {}).get("content") or []) for one in choices)

    def speed(self, start: float, end: float) -> float:
        """Returns the tokens per second that the engine sent between two moments."""
        return sum(count for at, count in self.sent if start < at <= end) / (end - start)


class SeatMeasurement:
    """Measures the slowest session's speed at each number of sessions."""

    def __init__(self, host: str, floor: float | None, runs: int, history: int) -> None:
        """Set up; `run` measures.

        Args:
            host: The engine's address.
            floor: The tokens per second that every session must reach; None names no cap.
            runs: How often each number of sessions is measured.
            history: The length of each session's history in tokens, about.
        """
        self.host, self.floor, self.runs, self.history = host, floor, runs, history
        self.levels: list[dict[str, Any]] = []
        self.at_once = 0  # how many sessions the engine runs at once
        self.sessions: list[Session] = []  # each is used again at every higher number

    def gauges(self) -> dict[str, float]:
        """Returns the engine's own numbers.

        Raises:
            MeasureError: The address does not tell them.
        """
        try:
            with urllib.request.urlopen(f"{self.host}/metrics", timeout=10) as response:
                text = response.read().decode("utf-8", "replace")
        except OSError as error:
            raise MeasureError(f"{self.host}/metrics does not answer: {error}") from error
        found: dict[str, float] = {}
        for name, value in GAUGE.findall(text):
            found[name] = found.get(name, 0) + float(value)
        if not all(name in found for name in (*BUSY, *ROOM)):
            raise MeasureError(f"{self.host} does not tell its load; name the engine's own port")
        return found

    def most(self) -> int:
        """Returns how many sessions the engine runs at once.

        Raises:
            MeasureError: Somebody else uses the engine.
        """
        for _ in range(IDLE_LOOKS):
            gauges = self.gauges()
            if not any(gauges[name] for name in BUSY):
                return int(min(gauges[name] for name in ROOM))
            time.sleep(IDLE_LOOK_S)
        raise MeasureError("the engine works for somebody else; measure on an idle machine")

    def once(self, model: str, count: int) -> tuple[float, int]:
        """Measures `count` sessions once.

        Returns:
            tuple[float, int]: The slowest session's tokens per second, and the longest prompt.

        Raises:
            MeasureError: An answer is wrong, or there was no time in which all of them wrote.
        """
        self.most()
        while len(self.sessions) < count:
            self.sessions.append(Session(self.host, model, len(self.sessions), self.history))
            self.sessions[-1].warm()
        sessions = self.sessions[:count]
        together = threading.Barrier(count)
        with ThreadPoolExecutor(count) as pool:
            for done in [pool.submit(session.answer, together) for session in sessions]:
                done.result()
        start = max(session.sent[0][0] for session in sessions)
        end = min(session.sent[-1][0] for session in sessions)
        if end <= start:
            raise MeasureError(f"{count} sessions never wrote at the same time")
        slowest = min(session.speed(start, end) for session in sessions)
        return slowest, max(session.prompt_tokens for session in sessions)

    def run(self) -> dict[str, Any]:
        """Measures level after level.

        Returns:
            dict[str, Any]: The record.

        Raises:
            MeasureError: The machine has no tier, or a run failed.
        """
        tier = SeatCaps.tier()
        if tier is None:
            raise MeasureError("this machine is of no tier that the table knows")
        most, (model, context) = self.most(), decode_speed.served_model(self.host)
        self.at_once = most
        prompt = 0
        for count in (count for count in LEVELS if count <= most):
            speeds = []
            for _ in range(self.runs):
                speed, prompt = self.once(model, count)
                speeds.append(speed)
            middle = statistics.median(speeds)
            spread = round((max(speeds) - min(speeds)) / middle * 100, 1) if middle else 0.0
            level = {"sessions": count, "tok_s": middle, "spread_pct": spread, "runs": speeds}
            self.levels.append(level)
            say(f"{count:3} sessions: slowest {middle:7.3f} tok/s, spread {spread} %")
        left_out = [count for count in LEVELS if count > most]
        if left_out:
            say(f"not measured: {left_out} sessions; the engine runs {most} at once")
        seats, limit = self.cap()
        return {
            "schema": 1,
            "tier": tier,
            "seats": seats,
            "floor_tok_s": self.floor,
            "limited_by": limit,
            "model": model,
            "max_context": context,
            "version": __version__,
            "prompt_tokens": prompt,
            "answer_tokens": ANSWER_TOKENS,
            "measured_utc": time.strftime("%Y-%m-%d", time.gmtime()),
            "levels": self.levels,
            "engine_sessions": most,
            "not_measured": left_out,
        }

    def cap(self) -> tuple[int | None, str | None]:
        """Returns the last number of sessions before one under the floor, and what limits it.

        No cap without a floor, or when one session alone is under it. "engine": the engine runs no
        more sessions at once. "highest measured": it does, but no higher number was measured.
        """
        if self.floor is None:
            return None, None
        seats = None
        for level in self.levels:
            if level["tok_s"] < self.floor:
                return seats, "floor"
            seats = level["sessions"]
        return seats, "engine" if seats == self.at_once else HIGHEST


def main(arguments: list[str] | None = None) -> int:
    """Runs the measurement; returns the exit status."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("--floor", type=float, help="tokens per second and session")
    parser.add_argument("--host", default="http://localhost:18000", help="the engine's own port")
    parser.add_argument("--runs", type=int, default=decode_speed.PUBLISH_MIN_RUNS)
    parser.add_argument(
        "--history", type=int, default=16_000, help="tokens of each session's history"
    )
    parser.add_argument(
        "--build", default="", help="the engine's build, as the record shall name it"
    )
    parser.add_argument("--out", type=Path, help="the folder of the records")
    asked = parser.parse_args(arguments)
    if asked.floor is not None and not (math.isfinite(asked.floor) and asked.floor > 0):
        parser.error("--floor must be a number above 0")
    if asked.runs < 1 or asked.history < 0:
        parser.error("--runs must be above 0, --history not below it")
    if asked.floor is not None and asked.runs < decode_speed.PUBLISH_MIN_RUNS:
        parser.error(f"a cap needs {decode_speed.PUBLISH_MIN_RUNS} --runs or more")
    if asked.out and (asked.runs < decode_speed.PUBLISH_MIN_RUNS or not asked.build):
        parser.error(f"a record needs --build and {decode_speed.PUBLISH_MIN_RUNS} --runs or more")
    try:
        record = SeatMeasurement(
            asked.host.rstrip("/"), asked.floor, asked.runs, asked.history
        ).run()
    except (MeasureError, OSError) as error:
        sys.stderr.write(f"❌ {error}\n")
        return 1
    if record["seats"]:
        limit = record["limited_by"]
        why = f"limited by the {limit}" if limit != HIGHEST else limit
        say(f"{record['tier']}: {record['seats']} sessions ({why})")
    elif record["limited_by"]:
        say(f"{record['tier']}: no number of sessions holds the floor of {asked.floor} tok/s")
    if asked.out:
        asked.out.mkdir(parents=True, exist_ok=True)
        path = asked.out / f"{record['tier']}.json"
        path.write_text(json.dumps({**record, "build": asked.build}, indent=2) + "\n", "utf-8")
        say(f"Record: {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
