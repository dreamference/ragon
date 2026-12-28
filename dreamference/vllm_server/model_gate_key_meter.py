"""What one model request used, read along from its answer (USAGE_LIMITS §4, RAGON_CLAUDE_API CL-47).

Copied beside `model_gate_key_usage.py` into the gate's container (standard library only).
"""

import json
import re
import string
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
LINE_END: Final[bytes] = b"\n"
DATA: Final[bytes] = b"data:"
DATA_SCHEME: Final[str] = "data:"
DONE: Final[bytes] = b"[DONE]"
DELTA: Final[str] = ".delta"
HTTP_OK: Final[int] = 200
# The events that end a response, and how one says that it failed.
ENDS: Final[tuple[str, ...]] = ("response.completed", "response.incomplete")
FAILS: Final[tuple[str, ...]] = ("response.failed", "error")
FAILED_STATES: Final[tuple[str, ...]] = ("failed", "cancelled", "in_progress", "queued")
# A JSON answer and a line of a stream up to this size are read whole at their end. Of a longer one
# only this much is kept for an estimate, and the rest is looked through for the report and the end.
# A quote inside a text is escaped there, so what the model wrote matches none of these.
READ_WHOLE: Final[int] = 1 << 20
OVERLAP: Final[int] = 4096
LOOK_AT: Final[int] = 4 * OVERLAP  # small pieces are looked through together
USAGE_OBJECT: Final[re.Pattern[bytes]] = re.compile(
    rb'"usage"\s*:\s*(\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\})'
)
FAILURE: Final[re.Pattern[bytes]] = re.compile(
    rb'"error"\s*:\s*[{"]|"status"\s*:\s*"(?:failed|cancelled)"'
)
# How the end of a longer line says what event it was, when its start does not. The event repeats the
# request's tools, which may have any names in them: only the last bracket is sure to be its own.
LAST_EVENT: Final[re.Pattern[bytes]] = re.compile(
    rb'"type"\s*:\s*"(response\.[a-z_.]+)"\s*(?:,\s*"sequence_number"\s*:\s*\d+\s*)?\}\s*\Z'
)
# The strings in an answer that the model wrote; the others are its framing.
GENERATED: Final[tuple[str, ...]] = (
    "content",
    "text",
    "reasoning",
    "reasoning_content",
    "refusal",
    "name",
    "arguments",
    "input",
    "code",
    "query",
)
# Where JSON that was cut stands: its strings, the last one perhaps without an end, and its brackets.
TOKENS: Final[re.Pattern[str]] = re.compile(
    r'"[^"\\]*+(?:\\.[^"\\]*+)*+(?:(")|\\?\Z)|[\[\]{}]', re.DOTALL
)
QUOTE: Final[str] = '"'
USAGE: Final[str] = "usage"
CLOSES: Final[dict[str, str]] = {"{": "}", "[": "]"}
HALF_ESCAPE: Final[re.Pattern[str]] = re.compile(r"(?<!\\)((?:\\\\)*)\\(?:u[0-9a-fA-F]{0,3})?\Z")
HALF_WORD: Final[str] = string.ascii_letters + string.digits + "+-."
# What may be missing before the brackets, in a string and outside of one.
MENDS_STRING: Final[tuple[str, ...]] = ('"', '":null')
MENDS: Final[tuple[str, ...]] = ("", "null", ":null", '"":null')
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
        self.whole: bytearray | None = None  # a JSON answer, its first `READ_WHOLE` bytes at most
        self.length = 0  # of all of it
        self.long = False  # the JSON answer, or the line that is being read, is longer than that
        self.kind = ""  # the event of such a line, as its start names it
        self.found: object = (
            None  # the last report in it, which counts when the line ends a response
        )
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
        try:
            kept = self.observe(piece)
        except Exception as error:  # noqa: BLE001 - no fault in the counting may stop an answer
            self.fault = f"{type(error).__name__}: {error}"
            before = b"" if self.long else bytes(self.held)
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
        *whole, rest = piece.split(LINE_END)
        kept = bytearray()
        for part in whole:
            kept += self.take(part, LINE_END)
        kept += self.take(rest)
        return bytes(kept)

    def take(self, part: bytes, end: bytes = b"") -> bytes:
        """Reads the next part of a line; what may go on now.

        A line waits for its end, since it may be the report. One that is longer than `READ_WHOLE`
        is not the report that is hidden, which is a few numbers: it goes on as it comes.
        """
        if self.fault:
            return part + end
        line = part
        if not self.long:
            self.held += part
            if not end and len(self.held) <= READ_WHOLE:
                return b""
            line = bytes(self.held)
            self.held.clear()
        passes = True
        try:
            if self.long or not end:
                self.skim(line, last=bool(end))
            else:
                passes = self.passes(line)
        except Exception as error:  # noqa: BLE001 - as in `feed`
            self.fault = f"{type(error).__name__}: {error}"
            self.held.clear()
        return line + end if passes else b""

    def skim(self, part: bytes, *, last: bool) -> None:
        """Reads a part of a line that is too long to be kept.

        The text in its first part counts in an estimate. The end of a response is such a line when
        the answer and the tools it repeats are long: its report and how it ended are looked for.
        """
        if not self.long:
            self.long, self.hidden, self.found = True, False, None
            record = self.mended(part[len(DATA) :]) if part.startswith(DATA) else None
            record = record or {}
            self.kind = str(record.get("type", ""))
            self.count({"type": DELTA, **record})  # the type may be behind the text
        self.look(part, last=last)
        if last:
            end = LAST_EVENT.search(self.held)
            kind = end[1].decode() if end is not None else self.kind
            self.held.clear()
            self.long = False
            self.judge({"type": kind})
            if kind in ENDS:
                self.ended = True
                self.report(self.found)

    def look(self, piece: bytes, *, last: bool = False) -> None:
        """Looks for a report, and in JSON for a failure, in what is not kept but for an overlap."""
        self.held += piece
        if len(self.held) < LOOK_AT and not last:
            return
        window = bytes(self.held)
        del self.held[:-OVERLAP]
        if self.json:
            self.failed = self.failed or FAILURE.search(window) is not None
        for found in USAGE_OBJECT.finditer(window):
            self.found = json.loads(found[1])
            if self.json:
                self.report(self.found)

    def observe_json(self, piece: bytes) -> None:
        """Keeps a JSON answer, or looks for its report and its failure in one that is too long."""
        self.length += len(piece)
        if self.whole is not None and not self.long:
            self.whole += piece
            if len(self.whole) <= READ_WHOLE:
                return
            piece, self.long = bytes(self.whole), True
            del self.whole[READ_WHOLE:]
        self.look(piece)

    def rest(self) -> bytes:
        """The end of an answer whose last line was not ended."""
        if self.json or self.fault:
            return b""
        if self.long:
            self.take(b"", LINE_END)
            return b""  # What came of it went on.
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
        """Reads what can only be read at the end of an answer; a second call does nothing.

        A JSON answer that was cut is read as far as it came: whoever left it pays for the text that
        was there, or by the report when all of that was there.
        """
        self.rest()
        if self.whole is None:
            return
        text, self.whole = bytes(self.whole), None
        record = None if self.long else self.parsed(text)
        self.ended = record is not None
        if self.long:
            self.look(b"", last=True)
            self.ended = self.held.rstrip().endswith(b"}")
        self.held.clear()
        self.json = False
        record = self.mended(text) if record is None else record
        if record is None:
            return
        self.judge(record)
        self.report(record.get("usage"))
        # The part of a long answer that was not kept has as much text in it as the part that was.
        self.written = self.generated(record) * self.length // len(text)

    @staticmethod
    def parsed(text: str | bytes) -> dict[str, Any] | None:
        """The object that a text is; None when it is none."""
        try:
            record = json.loads(text)
        except (ValueError, RecursionError):
            return None
        return record if isinstance(record, dict) else None

    @classmethod
    def mended(cls, text: bytes) -> dict[str, Any] | None:
        """What an object that was cut says until there; None when it cannot be read.

        A number or a word at the end may be a part of one and is left out, and so is a report that
        was not there to its end.
        """
        said = text.decode("utf-8", "ignore")
        ends: list[str] = []
        inside = False
        for token in TOKENS.finditer(said):
            mark = token[0][0]
            if mark == QUOTE:
                inside = token[1] is None
            elif mark in CLOSES:
                ends.append(CLOSES[mark])
            elif ends:
                ends.pop()
        said = HALF_ESCAPE.sub(r"\1", said) if inside else said.rstrip(HALF_WORD)
        closing = "".join(reversed(ends))
        for missing in MENDS_STRING if inside else MENDS:
            record = cls.parsed(said + missing + closing)
            if record is not None:
                if len(ends) > 1 and next(reversed(record), "") == USAGE:
                    del record[USAGE]
                return record
        return None

    @classmethod
    def generated(cls, record: dict[str, Any]) -> int:
        """The bytes that the model wrote in a JSON answer, on any of the routes."""
        found: list[str] = []
        left = [record.get("choices"), record.get("output")]
        while left:
            one = left.pop()
            if isinstance(one, dict):
                found += [one[name] for name in GENERATED if isinstance(one.get(name), str)]
                left += one.values()
            elif isinstance(one, list):
                left += one
        return cls.size(found)

    def count(self, record: dict[str, Any]) -> None:
        """Adds what the model wrote in one event of a stream."""
        written = sum(len(text.encode("utf-8", "replace")) for text in self.texts(record))
        self.pieces += written > 0
        self.written += written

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
        self.count(record)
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
