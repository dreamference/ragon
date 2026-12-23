"""How many parallel sessions this machine runs above a speed floor: its cap in the node pool.

specs/DREAMFERENCE_FRONTDOOR.md §2.4.1 and M4. The number of parallel sessions goes up by one until the
slowest session falls below the floor. The cap is the last number that did not. Each session has
a history of its own, which the engine holds before the clock starts, and all of them then write an
answer at the same time. Only the time in which every session writes counts, and the engine itself
counts the tokens of that time. The answers are the ones
of `scripts/decode_speed.py` and are checked as there: a wrong answer ends the measurement.

Run it on the machine itself, against the engine's own port, with no other work on the machine:

    python3 scripts/measure_seats.py --floor TOKENS_PER_SECOND [--host http://localhost:18000] \
        [--runs 3] [--history 16000] [--out docs/dev/seats]

`--out` writes the tier's record, `<tier>.json`. Put its `seats` into the table in
`dreamference/hardware/seat_caps.py`; `tests/test_seat_caps.py` fails until both agree.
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
# A text can be cut into tokens in more than one way, so its count may differ a little from the answer's.
COUNT_SLACK: Final[float] = 0.02
COUNT_SLACK_TOKENS: Final[int] = 2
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
        self.pieces: list[tuple[float, str]] = []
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
        """Sends the conversation, and keeps when each piece of the answer came."""
        body = {
            "model": self.model,
            "messages": self.messages,
            "max_tokens": max_tokens,
            "temperature": 0,
            "stream": True,
            "stream_options": {"include_usage": True},
            "chat_template_kwargs": {"enable_thinking": False},
        }
        self.pieces, usage = [], {}
        with self.post("/v1/chat/completions", body) as response:
            for raw in response:
                chunk, piece = decode_speed._sse_line(raw)
                usage = (chunk or {}).get("usage") or usage
                if piece:
                    self.pieces.append((time.monotonic(), piece))
        self.tokens = int(usage.get("completion_tokens") or 0)
        self.prompt_tokens = int(usage.get("prompt_tokens") or 0)
        if not self.pieces or not self.tokens:
            raise MeasureError("an answer came without text, or without its number of tokens")
        return self.written()

    def post(self, path: str, body: dict[str, Any]) -> Any:  # noqa: ANN401 - urlopen's own type
        """Sends a request to the engine and returns the open answer."""
        data, headers = json.dumps(body).encode(), {"Content-Type": "application/json"}
        request = urllib.request.Request(f"{self.host}{path}", data=data, headers=headers)
        return urllib.request.urlopen(request, timeout=ANSWER_S)

    def written(self, until: float = math.inf) -> str:
        """Returns the part of the answer that had come at a moment."""
        return "".join(piece for at, piece in self.pieces if at <= until)

    def count(self, text: str) -> int:
        """Returns the tokens of a text as the engine counts them, which it says of a prompt."""
        if not text:
            return 0
        body = {"model": self.model, "prompt": text, "max_tokens": 1, "temperature": 0}
        with self.post("/v1/completions", body) as response:
            return int(json.loads(response.read())["usage"]["prompt_tokens"])

    def speed(self, start: float, end: float) -> float:
        """Returns the tokens per second between two moments.

        A stream names the tokens of the whole answer only, so the engine counts the text of the
        interval afterwards, when nothing is timed.

        Raises:
            MeasureError: The engine counts the whole text otherwise than when it wrote it.
        """
        whole = self.count(self.written())
        if abs(whole - self.tokens) > max(COUNT_SLACK_TOKENS, COUNT_SLACK * self.tokens):
            raise MeasureError(f"an answer of {self.tokens} tokens is counted as {whole}")
        return (self.count(self.written(end)) - self.count(self.written(start))) / (end - start)


class SeatMeasurement:
    """Raises the number of sessions until the slowest one is under the floor."""

    def __init__(self, host: str, floor: float, runs: int, history: int) -> None:
        """Set up; `run` measures.

        Args:
            host: The engine's address.
            floor: The tokens per second that every session must reach.
            runs: How often each number of sessions is measured.
            history: The length of each session's history in tokens, about.
        """
        self.host, self.floor, self.runs, self.history = host, floor, runs, history
        self.levels: list[dict[str, Any]] = []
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
        start = max(session.pieces[0][0] for session in sessions)
        end = min(session.pieces[-1][0] for session in sessions)
        if end <= start:
            raise MeasureError(f"{count} sessions never wrote at the same time")
        slowest = min(session.speed(start, end) for session in sessions)
        return slowest, max(session.prompt_tokens for session in sessions)

    def run(self) -> dict[str, Any]:
        """Measures level after level.

        Returns:
            dict[str, Any]: The record.

        Raises:
            MeasureError: The machine has no tier, one session is too slow already, or a run failed.
        """
        tier = SeatCaps.tier()
        if tier is None:
            raise MeasureError("this machine is of no tier that the table knows")
        most, (model, context) = self.most(), decode_speed.served_model(self.host)
        seats, prompt = 0, 0
        for count in range(1, most + 1):
            speeds = []
            for _ in range(self.runs):
                speed, prompt = self.once(model, count)
                speeds.append(speed)
            middle = statistics.median(speeds)
            spread = round((max(speeds) - min(speeds)) / middle * 100, 1) if middle else 0.0
            level = {"sessions": count, "tok_s": middle, "spread_pct": spread, "runs": speeds}
            self.levels.append(level)
            say(f"{count:3} sessions: slowest {middle:7.3f} tok/s, spread {spread} %")
            if middle < self.floor:
                break
            seats = count
        if not seats:
            raise MeasureError(f"one session alone is under the floor of {self.floor} tok/s")
        return {
            "schema": 1,
            "tier": tier,
            "seats": seats,
            "floor_tok_s": self.floor,
            # "engine": the engine runs no more at once, so the floor was not reached.
            "limited_by": "floor" if seats < len(self.levels) else "engine",
            "model": model,
            "max_context": context,
            "version": __version__,
            "prompt_tokens": prompt,
            "answer_tokens": ANSWER_TOKENS,
            "measured_utc": time.strftime("%Y-%m-%d", time.gmtime()),
            "levels": self.levels,
        }


def main(arguments: list[str] | None = None) -> int:
    """Runs the measurement; returns the exit status."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("--floor", type=float, required=True, help="tokens per second and session")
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
    if asked.floor <= 0 or asked.runs < 1 or asked.history < 0:
        parser.error("--floor and --runs must be above 0, --history not below it")
    if asked.out and (asked.runs < decode_speed.PUBLISH_MIN_RUNS or not asked.build):
        parser.error(f"a record needs --build and {decode_speed.PUBLISH_MIN_RUNS} --runs or more")
    try:
        record = SeatMeasurement(
            asked.host.rstrip("/"), asked.floor, asked.runs, asked.history
        ).run()
    except (MeasureError, OSError) as error:
        sys.stderr.write(f"❌ {error}\n")
        return 1
    say(f"{record['tier']}: {record['seats']} sessions (limited by the {record['limited_by']})")
    if asked.out:
        asked.out.mkdir(parents=True, exist_ok=True)
        path = asked.out / f"{record['tier']}.json"
        path.write_text(json.dumps({**record, "build": asked.build}, indent=2) + "\n", "utf-8")
        say(f"Record: {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
