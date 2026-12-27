"""What one model request used, read along from its answer (USAGE_LIMITS §4, RAGON_CLAUDE_API CL-47).

Copied beside `model_gate_key_usage.py` into the gate's container (standard library only).
"""

import json
import re
from collections.abc import Iterator
from typing import Any, Final

# The names a day's counts have (`COUNTS` of `model_gate_key_usage.py`).
INPUT: Final[str] = "input_tokens"
OUTPUT: Final[str] = "output_tokens"
# The routes whose stream has the usage only when it is asked for.
ASKED_FOR: Final[tuple[str, ...]] = ("/v1/chat/completions", "/v1/completions")
STREAM_OPTIONS: Final[str] = "stream_options"
INCLUDE_USAGE: Final[str] = "include_usage"
# Where a request has what the model reads.
READ_FIELDS: Final[tuple[str, ...]] = (
    "instructions",
    "messages",
    "input",
    "prompt",
    "suffix",
    "tools",
    "functions",
)
# English text and code have three to four bytes in a token (`group_endpoint/request_length.py`).
BYTES_PER_TOKEN: Final[int] = 3
# Embedded files and images are no text to the model, in whatever field: a data URL, also inside a
# text, and a string that is nothing but base64.
DATA_URL: Final[re.Pattern[str]] = re.compile(
    r"data:[\w.+-]+/[\w.+-]+(?:;[^,;\s]{1,100})*,[A-Za-z0-9+/_=%-]*"
)
BASE64: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9+/_\-\r\n]+={0,2}\s*")
BASE64_FROM: Final[int] = 512  # characters; no word is as long
# The same in a body that goes on unread: a run of these bytes, however it is cut into pieces.
BASE64_RUN: Final[re.Pattern[bytes]] = re.compile(rb"[A-Za-z0-9+/_=-]{512,}")
RUN_START: Final[re.Pattern[bytes]] = re.compile(rb"[A-Za-z0-9+/_=-]*")
RUN_END: Final[re.Pattern[bytes]] = re.compile(rb"[A-Za-z0-9+/_=-]{1,511}\Z")
DATA: Final[bytes] = b"data:"
DATA_SCHEME: Final[str] = "data:"
DONE: Final[bytes] = b"[DONE]"
DELTA: Final[str] = ".delta"
HTTP_OK: Final[int] = 200
# The events that end a response, and how one says that it failed.
ENDS: Final[tuple[str, ...]] = ("response.completed", "response.incomplete")
FAILS: Final[tuple[str, ...]] = ("response.failed", "error")
FAILED_STATES: Final[tuple[str, ...]] = ("failed", "cancelled", "in_progress", "queued")
# A JSON answer up to this size is read whole at its end; of a longer one only these are looked for.
# A quote inside a text is escaped there, so what the model wrote matches none of them.
READ_WHOLE: Final[int] = 1 << 20
OVERLAP: Final[int] = 4096
USAGE_OBJECT: Final[re.Pattern[bytes]] = re.compile(
    rb'"usage"\s*:\s*(\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\})'
)
FAILURE: Final[re.Pattern[bytes]] = re.compile(
    rb'"error"\s*:\s*[{"]|"status"\s*:\s*"(?:failed|cancelled)"'
)
# What names the request's session in its body (`group_endpoint/session_key.py`).
SESSION_FIELDS: Final[tuple[str, ...]] = (
    "prompt_cache_key",
    "previous_response_id",
    "client_metadata",
)
MAX_COUNT: Final[int] = (1 << 63) - 1


class ModelGateKeyMeter:
    """The one meter: what a request used, read along from its answer, whatever way it goes.

    The engine reports the tokens at the end of an answer, in a stream only when it was asked to:
    the gate asks for a caller that is counted, and keeps that report from a client that did not.
    The report counts. Without one, an answer that is whole and one that the client left are
    estimated from the length of what was asked and answered until then. An answer that failed, or
    that the engine did not finish, is free.

    Nothing the engine sends, and no fault in here, changes or stops the answer.
    """

    def __init__(self, path: str, body: bytes | None, *, asks: bool = True) -> None:
        """Reads a request, and has a stream ask for its usage.

        Args:
            path: The engine's route.
            body: The request as it goes to the engine; None when it goes on unread, and `sent`
                gets it on its way.
            asks: Whether a stream is made to report. Without it the request stays as it is.
        """
        self.body = body or b""
        self.unread = body is None
        self.stream = False
        self.hides = False  # the client did not ask for the report
        self.usage: dict[str, Any] | None = None
        self.held = bytearray()
        self.hidden = False  # the line before was the report, so its empty line goes too
        self.pieces = 0
        self.written = 0
        self.names: dict[str, Any] = {}  # what the body says of its session
        self.whole: bytearray | None = None  # a JSON answer, until it is longer than `READ_WHOLE`
        self.json: bool | None = None  # what the answer is; None before its first byte
        self.ended = False  # the answer is whole
        self.failed = False
        self.fault = ""  # what went wrong in here
        self.asked = 0  # the bytes of an unread request, without embedded files
        self.run = bytearray()  # what may be the start of an embedded file
        self.in_run = False
        if body is None:
            return
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return
        if not isinstance(record, dict):
            return
        self.names = {name: record[name] for name in SESSION_FIELDS if name in record}
        self.stream = record.get("stream") is True
        if not self.stream or path not in ASKED_FOR or not asks:
            return
        options = record.get(STREAM_OPTIONS)
        if options is not None and not isinstance(options, dict):
            return  # The engine says what is wrong with it.
        if not (options or {}).get(INCLUDE_USAGE):
            self.hides = True
            record[STREAM_OPTIONS] = {**(options or {}), INCLUDE_USAGE: True}
            self.body = json.dumps(record).encode("utf-8")

    def sent(self, piece: bytes) -> None:
        """Counts a piece of a request that goes to the engine unread."""
        try:
            self.count_sent(piece)
        except Exception as error:  # noqa: BLE001 - no fault in the counting may stop a request
            self.fault = f"{type(error).__name__}: {error}"

    def count_sent(self, piece: bytes) -> None:
        """Adds a piece's bytes, but for those of an embedded file."""
        if self.in_run:
            start = RUN_START.match(piece)
            piece = piece[start.end() :] if start is not None else piece
            if not piece:
                return
        data = bytes(self.run) + piece
        self.run.clear()
        self.in_run = False
        for found in BASE64_RUN.finditer(data):
            self.asked -= found.end() - found.start()
            self.in_run = found.end() == len(data)
        self.asked += len(data)
        if not self.in_run and (tail := RUN_END.search(data, max(len(data) - 511, 0))) is not None:
            self.run += tail[0]
            self.asked -= len(tail[0])

    # -- the answer ----------------------------------------------------------------------------

    def feed(self, piece: bytes) -> bytes:
        """Reads a piece of an answer; what of it goes to the client.

        That is all of it, but in a stream whose report the client did not ask for: there it is
        whole lines, without the report.
        """
        if self.fault:
            return piece
        before = bytes(self.held)
        try:
            kept = self.observe(piece)
        except Exception as error:  # noqa: BLE001 - no fault in the counting may stop an answer
            self.fault = f"{type(error).__name__}: {error}"
            self.held.clear()
            return before + piece if self.hides and not self.json else piece
        return kept if self.hides else piece

    def observe(self, piece: bytes) -> bytes:
        """Reads a piece of an answer, JSON or a stream; the lines of a stream that may go on."""
        if self.json is None:
            start = piece.lstrip()
            if not start:
                return piece
            self.json = start.startswith(b"{")
            self.whole = bytearray() if self.json else None
        if self.json:
            self.observe_json(piece)
            return piece
        *whole, rest = piece.split(b"\n")
        kept = bytearray()
        for line in whole:
            full = bytes(self.held) + line
            self.held.clear()
            if self.passes(full):
                kept += full + b"\n"
        self.held += rest
        return bytes(kept)

    def observe_json(self, piece: bytes) -> None:
        """Keeps a JSON answer, or looks for its report and its failure in one that is too long."""
        self.written += len(piece)
        if self.whole is not None:
            self.whole += piece
            if len(self.whole) <= READ_WHOLE:
                return
            piece, self.whole = bytes(self.whole), None
        window = bytes(self.held) + piece
        self.held[:] = window[-OVERLAP:]
        self.failed = self.failed or FAILURE.search(window) is not None
        for found in USAGE_OBJECT.finditer(window):
            self.report(json.loads(found[1]))

    def rest(self) -> bytes:
        """The end of an answer whose last line was not ended."""
        if self.json or self.fault:
            return b""
        line = bytes(self.held)
        self.held.clear()
        try:
            kept = bool(line) and self.passes(line)
        except Exception as error:  # noqa: BLE001 - as in `feed`
            self.fault = f"{type(error).__name__}: {error}"
            kept = True
        return line if kept and self.hides else b""

    def cut(self) -> None:
        """The engine closed before the length it named; a JSON answer is then an error to its client."""
        self.failed = self.failed or bool(self.json)

    def close(self) -> None:
        """Reads what can only be read at the end of an answer; a second call does nothing."""
        self.rest()
        if self.json and self.whole is None:
            self.ended = self.held.rstrip().endswith(b"}")
        if self.whole is None:
            return
        text, self.whole = bytes(self.whole), None
        self.held.clear()
        self.json, self.written = False, 0
        try:
            record = json.loads(text)
        except (ValueError, RecursionError):
            return  # It was cut.
        self.ended = True
        if isinstance(record, dict):
            self.judge(record)
            self.report(record.get("usage"))
            choices = record.get("choices")
            choices = choices if isinstance(choices, list) else []
            rows = [row for row in choices if isinstance(row, dict)]
            said = [[row.get("message"), row.get("text")] for row in rows]
            self.written = self.size([*said, record.get("output")])

    def judge(self, record: dict[str, Any]) -> None:
        """Notes a failure that an answer or an event of it tells."""
        if (
            record.get("error") is not None
            or record.get("status") in FAILED_STATES
            or record.get("type") in FAILS
        ):
            self.failed = True

    def report(self, usage: object) -> None:
        """Keeps the engine's report when it has both numbers."""
        if isinstance(usage, dict) and self.numbers(usage) is not None:
            self.usage = usage

    def passes(self, line: bytes) -> bool:
        """Reads one line of a stream; whether the client gets it."""
        after, self.hidden = self.hidden, False
        if not line.startswith(DATA):
            return not (after and not line.strip())
        text = line[len(DATA) :]
        if text.strip() == DONE:
            self.ended = True
            return True
        try:
            record = json.loads(text)
        except (ValueError, RecursionError):
            return True
        if not isinstance(record, dict):
            return True
        written = sum(len(text.encode("utf-8", "replace")) for text in self.texts(record))
        self.pieces += written > 0
        self.written += written
        self.judge(record)
        response = record.get("response")
        if isinstance(response, dict) and record.get("type") in ENDS:
            self.ended = True
            self.judge(response)
            self.report(response.get("usage"))
        usage = record.get("usage")
        if isinstance(usage, dict):
            self.report(usage)
            # The report is the last word of a stream, whether its list of choices is empty or not there.
            self.ended = self.ended or not record.get("choices")
            self.hidden = self.hides and record.get("choices") == []
        return not self.hidden

    @classmethod
    def texts(cls, record: dict[str, Any]) -> Iterator[str]:
        """What the model wrote in one event of a stream, on any of the routes."""
        if str(record.get("type")).endswith(DELTA) and isinstance(record.get("delta"), str):
            yield record["delta"]
        choices = record.get("choices")
        for choice in choices if isinstance(choices, list) else ():
            if isinstance(choice, dict):
                yield from cls.strings([choice.get("delta"), choice.get("text")])

    @classmethod
    def strings(cls, value: object) -> Iterator[str]:
        """Every string in a value, without the files that are embedded in it."""
        left = [value]
        while left:
            one = left.pop()
            if isinstance(one, str):
                text = DATA_URL.sub("", one) if DATA_SCHEME in one else one
                if len(text) < BASE64_FROM or BASE64.fullmatch(text) is None:
                    yield text
            elif isinstance(one, dict):
                left += one.values()
            elif isinstance(one, list):
                left += one

    @classmethod
    def size(cls, value: object) -> int:
        """The bytes of every string in a value."""
        return sum(len(text.encode("utf-8", "replace")) for text in cls.strings(value))

    # -- the counts ----------------------------------------------------------------------------

    def used(self, status: int | None, *, left: bool) -> dict[str, Any] | None:
        """The engine's report, else an estimate; None when the request is free.

        Args:
            status: The answer's status; None when it had none yet.
            left: Whether the client left first.
        """
        self.close()
        if self.failed or self.fault or not (status == HTTP_OK or (status is None and left)):
            return None
        if not (left or self.ended):
            return None  # The engine stopped in the middle.
        if self.usage is not None:
            return self.usage
        size = self.asked + len(self.run)
        if not self.unread:
            try:
                record = json.loads(self.body)
            except (ValueError, RecursionError):
                record = None
            if not isinstance(record, dict):
                return None
            size = self.size([record.get(name) for name in READ_FIELDS])
        return {
            INPUT: max(size // BYTES_PER_TOKEN, 1),
            OUTPUT: max(self.written // BYTES_PER_TOKEN, self.pieces),
        }

    def charge(self, used: dict[str, Any], least: int = 0) -> tuple[int, int, int, bool]:
        """What `used` answered, as it is written down.

        Args:
            used: The report or the estimate.
            least: The tokens that count as cached whatever the engine reports (UL-6).

        Returns:
            The new input, the cached input and the output, and whether they are an estimate.
        """
        prompt, cached, output = self.numbers(used) or (0, 0, 0)
        cached = min(max(cached, least), prompt)
        return prompt - cached, cached, output, used is not self.usage

    @staticmethod
    def numbers(usage: dict[str, Any]) -> tuple[int, int, int] | None:
        """The input, its cached part and the output of a report; None when it lacks one."""
        prompt = usage.get("input_tokens", usage.get("prompt_tokens"))
        output = usage.get("output_tokens", usage.get("completion_tokens"))
        details = usage.get("input_tokens_details", usage.get("prompt_tokens_details"))
        cached = details.get("cached_tokens") if isinstance(details, dict) else 0
        if type(prompt) is not int or type(output) is not int:
            return None
        if not (0 <= prompt <= MAX_COUNT and 0 <= output <= MAX_COUNT):
            return None
        cached = cached if type(cached) is int and cached > 0 else 0
        return prompt, min(cached, prompt), output
