"""Reads Ragon's own lines of a node's `authorized_keys`.

The launcher of a Mac or Windows node reads them in the same way (`KeyLine` in
ragon-rs/src/node_pairing.rs); `ragon-rs/tests/fixtures/node_key_lines.json` holds the cases of both.
"""

import re
from dataclasses import dataclass, replace
from typing import Final

from dreamference.node.node_pairing import (
    KEY_COMMENT,
    KEY_PRIMARY,
    MIN_KEY_FIELDS,
    PAIRING_PROBE_PREFIX,
    ROLE_KEY_PREFIX,
)

BLANKS: Final[str] = " \t"
FORCED: Final[list[str]] = ["serve-job", "--key"]
COMMAND: Final[str] = "command"
QUOTE: Final[str] = '"'
ESCAPE: Final[str] = "\\"
TAG: Final[re.Pattern[str]] = re.compile(
    rf"(?:{ROLE_KEY_PREFIX}|{PAIRING_PROBE_PREFIX})?[0-9a-f]{{16}}"
)


@dataclass(frozen=True)
class KeyLine:
    """A line that Ragon wrote: its forced command is `serve-job`, its comment has Ragon's mark."""

    options: str
    words: tuple[str, ...]  # the key's type, its body, and the words of the comment
    tag: str  # with the prefix of a staged or a role-only key

    @classmethod
    def read(cls, line: str) -> "KeyLine | None":
        """Reads a line whatever else its administrator added to it; None when it is not Ragon's."""
        options, rest = cls._cut(line.strip(), BLANKS)
        words = tuple(rest.split())
        if options.startswith("#") or KEY_COMMENT not in words[MIN_KEY_FIELDS:]:
            return None
        left = options
        while left:
            option, left = cls._cut(left, ",")
            name, _, value = option.partition("=")
            *forced, tag = value.strip(QUOTE).split() or [""]
            if name.lower() == COMMAND and forced[-2:] == FORCED and TAG.fullmatch(tag):
                return cls(options, words, tag)
        return None

    @staticmethod
    def _cut(text: str, ends: str) -> tuple[str, str]:
        """Cuts at the first of `ends` outside quotes; an escaped quote does not end one."""
        quoted, before = False, ""
        for index, char in enumerate(text):
            if char == QUOTE and not (quoted and before == ESCAPE):
                quoted = not quoted
            elif char in ends and not quoted:
                return text[:index], text[index + 1 :]
            before = char
        return text, ""

    @property
    def primary(self) -> str:
        """The primary whose key the line says it is; empty when it does not say."""
        before = self.words[self.words.index(KEY_COMMENT, MIN_KEY_FIELDS) - 1]
        return before.removeprefix(KEY_PRIMARY) if before.startswith(KEY_PRIMARY) else ""

    def role_only(self, primary: str) -> str:
        """The same line, for a key of this primary that may only ask for the accounts role."""
        options = self.options.replace(self.tag, f"{ROLE_KEY_PREFIX}{self.tag}")
        return replace(self, options=options).naming(primary)

    def naming(self, primary: str) -> str:
        """The same line, saying whose key it is."""
        mark = self.words.index(KEY_COMMENT, MIN_KEY_FIELDS)
        named = self.words[mark - 1].startswith(KEY_PRIMARY)
        kept = self.words[: mark - 1 if named else mark]
        return " ".join((self.options, *kept, f"{KEY_PRIMARY}{primary}", *self.words[mark:]))
