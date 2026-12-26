"""Read the accounting fields of a JSON reply without keeping its generated content."""

import codecs
import json
import re
from collections.abc import Generator
from typing import Final

Projection = dict[str, "Projection | None"]
Token = tuple[str, object]
DETAIL_FIELDS: Final[Projection] = {"cached_tokens": None}
USAGE_FIELDS: Final[Projection] = {
    "input_tokens": None,
    "output_tokens": None,
    "prompt_tokens": None,
    "completion_tokens": None,
    "input_tokens_details": DETAIL_FIELDS,
    "prompt_tokens_details": DETAIL_FIELDS,
}
ANSWER_FIELDS: Final[Projection] = {"usage": USAGE_FIELDS, "error": None, "status": None}
PART: Final = re.compile(
    r'(?P<space>[ \t\r\n]+)|(?P<symbol>[{}\[\],:"])|(?P<atom>[^ \t\r\n{}\[\],:"]+)'
)
STRING_PART: Final = re.compile(r'[^"\\\x00-\x1f]+|\\(?:["\\/bfnrt]|u[0-9a-fA-F]{4})|"')
BLOCK_SIZE: Final[int] = 16 * 1024
ESCAPE_LENGTH: Final[int] = 6
# Long strings cannot name an accounting field or status, even with Unicode escapes.
STRING_LIMIT: Final[int] = 256
# Engine counters and floating-point values fit well within this scalar limit.
ATOM_LIMIT: Final[int] = 256
DEPTH_LIMIT: Final[int] = 128
VALUE: Final[str] = "value"
ATOM: Final[str] = "atom"
SYMBOL: Final[str] = "symbol"
STRING: Final[str] = "string"
QUOTE: Final[str] = '"'
BACKSLASH: Final[str] = "\\"
OBJECT_START: Final[str] = "{"
OBJECT_END: Final[str] = "}"
ARRAY_START: Final[str] = "["
ARRAY_END: Final[str] = "]"
COLON: Final[str] = ":"
COMMA: Final[str] = ","


class ModelGateUsageJson:
    """Validate a streamed JSON document and project just the accounting fields."""

    def __init__(self) -> None:
        """Start with no buffered input or complete value."""
        self.decoder = codecs.getincrementaldecoder("utf-8")()
        self.pending_escape = ""
        self.atom = ""
        self.in_string = False
        self.string: str | None = ""
        self.document = self._document()
        next(self.document)
        self.complete = False
        self.answer: dict[str, object] | None = None

    def feed(self, data: bytes) -> None:
        """Read a piece of UTF-8 while retaining only small token fragments."""
        for offset in range(0, len(data), BLOCK_SIZE):
            self._scan(self.decoder.decode(data[offset : offset + BLOCK_SIZE]))

    def finish(self) -> dict[str, object] | None:
        """Return the projection only after the root value has ended."""
        self._scan(self.decoder.decode(b"", final=True))
        self._flush_atom()
        return self.answer if self.complete and not self.in_string else None

    def _emit(self, kind: str, value: object = None) -> None:
        if self.complete:
            raise ValueError("data after JSON reply")
        try:
            self.document.send((kind, value))
        except StopIteration as result:
            self.complete = True
            if isinstance(result.value, dict):
                self.answer = result.value

    def _flush_atom(self) -> None:
        if self.atom:
            self._emit(VALUE, json.loads(self.atom))
            self.atom = ""

    def _scan(self, text: str) -> None:
        text = self.pending_escape + text
        self.pending_escape = ""
        offset = 0
        while offset < len(text):
            if self.in_string:
                offset = self._scan_string(text, offset)
            else:
                match = PART.match(text, offset)
                assert match is not None
                offset = match.end()
                self._scan_part(match)

    def _scan_part(self, match: re.Match[str]) -> None:
        if match.lastgroup == ATOM:
            self.atom += match[0]
            if len(self.atom) > ATOM_LIMIT:
                raise OverflowError("JSON reply scalar is too large")
            return
        self._flush_atom()
        if match[0] == QUOTE:
            self.in_string = True
            self.string = ""
        elif match.lastgroup == SYMBOL:
            self._emit(match[0])

    def _scan_string(self, text: str, offset: int) -> int:
        match = STRING_PART.match(text, offset)
        if match is None:
            if text[offset] == BACKSLASH and len(text) - offset < ESCAPE_LENGTH:
                self.pending_escape = text[offset:]
                return len(text)
            raise ValueError("invalid JSON string")
        piece = match[0]
        if piece == QUOTE:
            self.in_string = False
            value = "" if self.string is None else json.loads(f'"{self.string}"')
            self._emit(STRING, value)
        elif self.string is not None:
            self.string = (
                self.string + piece if len(self.string) + len(piece) <= STRING_LIMIT else None
            )
        return match.end()

    @classmethod
    def _document(cls) -> Generator[None, Token, object]:
        first = yield
        return (yield from cls._value(first, ANSWER_FIELDS, 0))

    @classmethod
    def _value(
        cls, token: Token, fields: Projection | None, depth: int
    ) -> Generator[None, Token, object]:
        if depth > DEPTH_LIMIT:
            raise OverflowError("JSON reply is nested too deeply")
        kind, value = token
        if kind == OBJECT_START:
            return (yield from cls._object(fields, depth))
        if kind == ARRAY_START:
            yield from cls._array(depth)
            return True
        if kind in (VALUE, STRING):
            return value
        raise ValueError("expected JSON value")

    @classmethod
    def _object(cls, fields: Projection | None, depth: int) -> Generator[None, Token, object]:
        result: dict[str, object] = {}
        kind, key = yield
        if kind == OBJECT_END:
            return result
        while True:
            if kind != STRING or not isinstance(key, str):
                raise ValueError("expected JSON member")
            separator, _ = yield
            if separator != COLON:
                raise ValueError("expected JSON colon")
            value = yield
            child = yield from cls._value(value, fields.get(key) if fields else None, depth + 1)
            if fields and key in fields:
                result[key] = child
            delimiter, _ = yield
            if delimiter == OBJECT_END:
                return result
            if delimiter != COMMA:
                raise ValueError("expected JSON object delimiter")
            kind, key = yield

    @classmethod
    def _array(cls, depth: int) -> Generator[None, Token, None]:
        value = yield
        if value[0] == ARRAY_END:
            return
        while True:
            yield from cls._value(value, None, depth + 1)
            delimiter, _ = yield
            if delimiter == ARRAY_END:
                return
            if delimiter != COMMA:
                raise ValueError("expected JSON array delimiter")
            value = yield
