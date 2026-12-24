r"""Reads TOML 1.1 with Python's `tomllib`, which knows TOML 1.0 only.

Codex, the Rust parts of Ragon and the desktop app read the same configuration files with TOML 1.1
parsers. A file that uses one of its additions (a comma or a line break at the end of an inline table,
`\e` and `\xHH` in a string, a time without seconds) worked there and was refused here, so a switch
was on in one half of the product and off in the other. `loads` and `load` stand in for the functions of
`tomllib`: text that it refuses is written in TOML 1.0 and read once more. Text that is not TOML 1.1
either is still a `TOMLDecodeError`. Two things more are read, because the Rust parser reads them:
a line break beside the `=` in an inline table, and a byte order mark at the start (Notepad writes one).

Standard library only: scripts/jetbrains_offline_install.py loads this file by its path, and
ragon-rs/desk-env/bin holds a copy (tests/test_toml_reader.py compares the two).
"""

import re
import tomllib
from typing import IO, Any, Final

TOMLDecodeError = tomllib.TOMLDecodeError
OPEN: Final[str] = "{"
CLOSE: Final[str] = "}"
COMMA: Final[str] = ","
EQUALS: Final[str] = "="
OPENING: Final[tuple[str, ...]] = (OPEN, "[")
CLOSING: Final[tuple[str, ...]] = (CLOSE, "]")
QUOTES: Final[tuple[str, ...]] = ('"', "'")

# What the text is cut into. A string that never ends matches as a `mark`.
TOKEN: Final[re.Pattern[str]] = re.compile(
    r'(?P<basic>"""(?:[^\\"]|\\.|"(?!""))*+"{3,5}|"(?!"")(?:[^\\"\n]|\\.)*+")'
    r"|(?P<literal>'''(?:[^']|'(?!''))*+'{3,5}|'(?!'')[^'\n]*+')"
    r"|(?P<comment>#(?:[^\r\n]|\r(?!\n))*+)"
    r"|(?P<line>\r?\n)"
    r"|(?P<space>[ \t]++)"
    r"|(?P<plain>[^\s\"'#{}\[\],=]++)"
    r"|(?P<mark>.)",
    re.DOTALL,
)
NOT_IN_COMMENT: Final[re.Pattern[str]] = re.compile(r"[\x00-\x08\x0a-\x1f\x7f]")
ESCAPE: Final[re.Pattern[str]] = re.compile(r"\\(?:(e)|x([0-9A-Fa-f]{2})|.)", re.DOTALL)
SHORT_TIME: Final[re.Pattern[str]] = re.compile(
    r"((?:^|\d{4}-\d\d-\d\d[Tt])\d\d:\d\d)(?=$|[Zz]$|[+-]\d\d:\d\d$)"
)


def loads(text: str) -> dict[str, Any]:
    """Parses a TOML 1.1 text.

    Raises:
        TOMLDecodeError: The text is not TOML 1.1.
    """
    text = text.removeprefix("\ufeff")
    try:
        return tomllib.loads(text)
    except TOMLDecodeError:
        older = _as_toml_1_0(text)
        if older == text:
            raise
    return tomllib.loads(older)


def load(stream: IO[bytes]) -> dict[str, Any]:
    """Parses a TOML 1.1 file that was opened in binary mode.

    Raises:
        TOMLDecodeError: The file is not TOML 1.1.
        UnicodeDecodeError: The file is not UTF-8.
    """
    return loads(stream.read().decode())


def _as_toml_1_0(text: str) -> str:
    """Writes what TOML 1.1 added in the older form; everything else stays, on the same line."""
    older = _Older()
    understood = all(
        getattr(older, f"add_{token.lastgroup}")(token.group()) for token in TOKEN.finditer(text)
    )
    return "".join(older.out) if understood else text


class _Older:
    """The text so far, in TOML 1.0. Each `add_` takes one kind of token; False: not TOML 1.1."""

    def __init__(self) -> None:
        self.out: list[str] = []
        self.open_marks: list[str] = []  # the brackets around the current token
        # The last two tokens that are not space, and where the last one stands.
        self.last = self.before = ""
        self.last_at = 0
        self.line_breaks = 0  # taken out of an inline table, put back after it
        self.must_end = False  # a line broke after a key or a value: `,`, `}` or `=` must follow

    def in_table(self) -> bool:
        return self.open_marks[-1:] == [OPEN]

    def add_space(self, piece: str) -> bool:
        in_table = self.in_table()
        self.out.append(" " if in_table else piece)
        return not (in_table and NOT_IN_COMMENT.search(piece))

    add_comment = add_space

    def add_line(self, piece: str) -> bool:
        if self.in_table():
            self.line_breaks += 1
            self.must_end = self.last not in (OPEN, COMMA, EQUALS)
            self.out.append(" ")
        else:
            self.out.append(piece + "\n" * self.line_breaks)
            self.line_breaks = 0
        return True

    def add_basic(self, piece: str) -> bool:
        return self.add_literal(ESCAPE.sub(_older_escape, piece))

    def add_plain(self, piece: str) -> bool:
        return self.add_literal(SHORT_TIME.sub(r"\1:00", piece))

    def add_literal(self, piece: str) -> bool:
        if self.must_end and piece not in (CLOSE, COMMA, EQUALS):
            return False
        self.must_end = False
        self.before, self.last, self.last_at = self.last, piece, len(self.out)
        self.out.append(piece)
        return True

    def add_mark(self, piece: str) -> bool:
        if piece in OPENING:
            self.open_marks.append(piece)
        elif piece in CLOSING and self.open_marks:
            self.open_marks.pop()
            if piece == CLOSE and self.last == COMMA and self.before not in (OPEN, COMMA):
                self.out[self.last_at] = ""
        return piece not in QUOTES and self.add_literal(piece)


def _older_escape(match: re.Match[str]) -> str:
    if match[1]:
        return r"\u001B"
    return rf"\u00{match[2]}" if match[2] else match[0]
