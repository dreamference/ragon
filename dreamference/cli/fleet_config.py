"""The fleet additions file of specs/DREAMFERENCE_FLEET_MONITORING.md §9, checked strictly.

The Rust reader (`ragon-rs/node-monitor/src/fleet_config.rs`) and this one read the same fixtures
(`ragon-rs/node-monitor/tests/fixtures/fleet/`); a verdict or a line number that differs is a bug.
Values are data: nothing here runs a command.
"""

import re
from collections.abc import Callable
from typing import Any, Final

from dreamference import toml_reader

HOUR: Final[re.Pattern[str]] = re.compile(r"([01][0-9]|2[0-3]):[0-5][0-9]")
DURATION: Final[re.Pattern[str]] = re.compile(r"[1-9][0-9]{0,11}[smhd]")
SIZE: Final[re.Pattern[str]] = re.compile(r"[1-9][0-9]{0,6}[KMGT]")
CONTROL: Final[re.Pattern[str]] = re.compile(r"[\x00-\x1f\x7f-\x9f]")
BASIC_STRING: Final[re.Pattern[str]] = re.compile(r'"(?:[^"\\]|\\[nt\\"])*"')
SWITCH_TABLE: Final[str] = "monitor.fleet"
TRUE: Final[str] = "true"
EQUALS: Final[str] = "="
SINGLE_BRACKET: Final[str] = "["
SWITCH_KEY: Final[str] = "enabled"
QUOTED: Final[str] = r'"((?:[^"\\]|\\[nt\\"])*)"\s*'
BARE: Final[str] = r"([A-Za-z0-9_-]+)\s*"
COMMENT: Final[re.Pattern[str]] = re.compile(r'^((?:[^"#]|"(?:[^"\\]|\\.)*")*)#.*$')
HEADER: Final[re.Pattern[str]] = re.compile(r"(\[\[?)(.*?)(\]\]?)")
ARRAY_BRACKETS: Final[int] = 2
DEFAULT_VALUES: Final[dict[str, str]] = {"daily_hour": "08:00", "quiet_hours": "23:00-07:00"}
BOOL: Final[str] = "bool"
DEFAULTS: Final[str] = "defaults"
COMPONENT: Final[str] = "component"
CLIENT: Final[str] = "client"
NODE: Final[str] = "node"
NAME_KEY: Final[str] = "node"
DOT: Final[str] = "."
PARENT: Final[str] = ".."
Refusal = tuple[int, str]


def _range(text: str) -> bool:
    first, dash, second = text.partition("-")
    return bool(dash) and all(HOUR.fullmatch(part) for part in (first, second))


def _path(text: str) -> bool:
    return text.startswith("/") and PARENT not in text.split("/")


STRING_CHECKS: Final[dict[str, Callable[[str], bool]]] = {
    "hour": lambda text: bool(HOUR.fullmatch(text)),
    "range": _range,
    "duration": lambda text: bool(DURATION.fullmatch(text)),
    "size": lambda text: bool(SIZE.fullmatch(text)),
    "class": lambda text: text in ("critical", "notice"),
    "path": _path,
    "name": bool,
}
FORMS: Final[dict[str, str]] = {
    "hour": "must be HH:MM",
    "range": "must be HH:MM-HH:MM",
    "duration": "must be a number and one of s, m, h, d",
    "size": "must be a number and one of K, M, G, T",
    "class": 'must be "critical" or "notice"',
    "path": "the path must be absolute and hold no `..`",
    "name": "must not be empty",
    BOOL: "must be true or false",
}
TABLES: Final[dict[str, dict[str, str]]] = {
    DEFAULTS: {"daily_hour": "hour", "quiet_hours": "range"},
    "backup": {"node": "name", "path": "path", "mount": BOOL, "every": "duration"},
    "mount": {"node": "name", "path": "path", "min_free": "size"},
    NODE: {"may_be_off": BOOL, "on_hours": "range"},
    CLIENT: {"always_on": BOOL, "window": "duration"},
    COMPONENT: {"class": "class"},
}
ARRAYS: Final[frozenset[str]] = frozenset({"backup", "mount"})
NAMED: Final[frozenset[str]] = frozenset({NODE, CLIENT, COMPONENT})
COMPONENT_NAME: Final[re.Pattern[str]] = re.compile(r"[^/]+/[^/]+")


class FleetConfig:
    """Reads and checks the additions file, like the Rust reader."""

    @classmethod
    def enabled(cls, config_text: str) -> bool:
        """Reads the switch `[monitor.fleet] enabled` (default off).

        Args:
            config_text: The text of `~/.config/dreamference/config.toml`.

        Returns:
            bool: True only for `enabled = true`.
        """
        inside = False
        for raw in config_text.split("\n"):
            body = COMMENT.sub(r"\1", raw.removesuffix("\r")).strip()
            header = HEADER.fullmatch(body)
            if header and len(header.group(1)) == len(header.group(3)):
                inside = (
                    header.group(1) == SINGLE_BRACKET and header.group(2).strip() == SWITCH_TABLE
                )
            elif inside and EQUALS in body:
                key, _, value = body.partition(EQUALS)
                if key.strip() == SWITCH_KEY:
                    return value.strip() == TRUE
        return False

    @classmethod
    def valid(cls, kind: str, value: object) -> bool:
        """Tells whether a value has the form its key demands.

        Args:
            kind: A key of `FORMS`.
            value: The value read.

        Returns:
            bool: True when it passes.
        """
        if kind == BOOL:
            return isinstance(value, bool)
        return isinstance(value, str) and not CONTROL.search(value) and STRING_CHECKS[kind](value)

    @classmethod
    def decode(cls, body: str) -> str | None:
        """Unescapes the inside of a double-quoted string.

        Args:
            body: The text between the quotes.

        Returns:
            str | None: The text, or None when it holds a raw control character.
        """
        try:
            return str(toml_reader.loads(f'v = "{body}"')["v"])
        except toml_reader.TOMLDecodeError:
            return None

    @classmethod
    def split_header(cls, text: str) -> list[str] | None:
        """Splits a header such as `component."node-b/power"` into its names.

        Args:
            text: The header without its brackets.

        Returns:
            list[str] | None: The names, or None when it is malformed.
        """
        names: list[str] = []
        rest = text.strip()
        while True:
            match = re.match(QUOTED, rest) or re.match(BARE, rest)
            if match is None:
                return None
            name = cls.decode(match.group(1)) if match.re.pattern == QUOTED else match.group(1)
            if name is None:
                return None
            names.append(name)
            rest = rest[match.end() :]
            if not rest:
                return names
            if rest[0] != DOT:
                return None
            rest = rest[1:].lstrip()

    @classmethod
    def lines(cls, text: str) -> tuple[list[dict[str, Any]], list[Refusal]]:
        """Reads tables and entries with their line numbers.

        Args:
            text: The file's text.

        Returns:
            tuple: The sections (path, array flag, line, entries) and the syntax refusals.
        """
        sections: list[dict[str, Any]] = []
        errors: list[Refusal] = []
        for number, raw in enumerate((line.removesuffix("\r") for line in text.split("\n")), 1):
            body = COMMENT.sub(r"\1", raw).strip()
            if not body:
                continue
            header = HEADER.fullmatch(body)
            if header and len(header.group(1)) == len(header.group(3)):
                path = cls.split_header(header.group(2))
                if path is None:
                    errors.append((number, "bad table name"))
                else:
                    array = len(header.group(1)) == ARRAY_BRACKETS
                    sections.append({"path": path, "array": array, "line": number, "entries": {}})
                continue
            problem = cls.add_entry(sections, body, number)
            if problem:
                errors.append((number, problem))
        return sections, errors

    @classmethod
    def scalar(cls, text: str) -> str | bool | int | None:
        r"""Reads a value: a double-quoted string (escapes `\n \t \\ \"`), true or false.

        Args:
            text: The text after the `=`.

        Returns:
            str | bool | int | None: The value, or None when it is none of these.
        """
        if text in (TRUE, "false"):
            return text == TRUE
        if BASIC_STRING.fullmatch(text):
            return cls.decode(text[1:-1]) or text[1:-1]
        if re.fullmatch(r"[0-9]{1,18}", text):
            return int(text)
        return None

    @classmethod
    def add_entry(cls, sections: list[dict[str, Any]], body: str, number: int) -> str | None:
        """Adds `key = value` to the last table.

        Args:
            sections: The tables so far.
            body: The line without its comment.
            number: Its line number.

        Returns:
            str | None: The refusal, or None.
        """
        key, equals, value = body.partition("=")
        key = key.strip()
        if not equals:
            return "expected `key = value` or a table header"
        if not sections:
            return "a key before any table"
        if key in sections[-1]["entries"]:
            return f"duplicate key `{key}`"
        parsed = cls.scalar(value.strip())
        if parsed is None:
            return "a value is a quoted string, true or false"
        sections[-1]["entries"][key] = (parsed, number)
        return None

    @classmethod
    def check_text(
        cls, text: str, nodes: list[str] | None = None, clients: list[str] | None = None
    ) -> tuple[dict[str, Any] | None, list[Refusal]]:
        """Checks the file strictly.

        Args:
            text: The file's text.
            nodes: Paired node names, or None to skip that check.
            clients: Client names the accounts service knows, or None to skip.

        Returns:
            tuple: The parsed additions (None when refused) and the refusals as (line, message).
        """
        sections, errors = cls.lines(text)
        parsed: dict[str, Any] = {"backup": [], "mount": [], DEFAULTS: dict(DEFAULT_VALUES)}
        seen: list[list[str]] = []
        for section in sections:
            errors.extend(cls.check_section(section, seen, nodes, clients, parsed))
        errors.sort(key=lambda item: item[0])
        return (None, errors) if errors else (parsed, [])

    @classmethod
    def shape(cls, section: dict[str, Any], seen: list[list[str]]) -> str | None:
        """Checks a table's name, array-ness and uniqueness.

        Args:
            section: One table from `lines`.
            seen: The single tables already met (updated).

        Returns:
            str | None: The refusal, or None.
        """
        path = section["path"]
        if path[0] not in TABLES or len(path) != 1 + (path[0] in NAMED):
            return "unknown table"
        if section["array"] != (path[0] in ARRAYS):
            return (
                "this table is not an array"
                if section["array"]
                else "this table is an array: use [[...]]"
            )
        if not section["array"]:
            if path in seen:
                return "table given twice"
            seen.append(path)
        return None

    @classmethod
    def references(
        cls, path: list[str], nodes: list[str] | None, clients: list[str] | None
    ) -> str | None:
        """Checks the node or client a table's name points at.

        Args:
            path: The table's names.
            nodes: Paired node names, or None.
            clients: Known client names, or None.

        Returns:
            str | None: The refusal, or None.
        """
        node = {NODE: path[-1], COMPONENT: path[-1].partition("/")[0]}.get(path[0])
        if path[0] == COMPONENT and not COMPONENT_NAME.fullmatch(path[1]):
            return "a component is named `node/component`"
        if node is not None and nodes is not None and node not in nodes:
            return f"`{node}` is not a paired node"
        if path[0] == CLIENT and clients is not None and path[1] not in clients:
            return f"`{path[1]}` is not a client the accounts service knows"
        return None

    @classmethod
    def check_section(
        cls,
        section: dict[str, Any],
        seen: list[list[str]],
        nodes: list[str] | None,
        clients: list[str] | None,
        parsed: dict[str, Any],
    ) -> list[Refusal]:
        """Checks one table and records it into `parsed`.

        Args:
            section: One table from `lines`.
            seen: The single tables already met (updated).
            nodes: Paired node names, or None.
            clients: Known client names, or None.
            parsed: The result being built (updated).

        Returns:
            list[Refusal]: The refusals.
        """
        problem = cls.shape(section, seen)
        if problem:
            return [(section["line"], problem)]
        path, line, entries = section["path"], section["line"], section["entries"]
        problems: list[Refusal] = []
        good: dict[str, tuple[Any, int]] = {}
        problem = cls.references(path, nodes, clients)
        if problem:
            problems.append((line, problem))
        for key, (value, number) in entries.items():
            kind = TABLES[path[0]].get(key)
            if kind is None:
                problems.append((number, f"unknown key `{key}`"))
            elif not cls.valid(kind, value):
                problems.append((number, f"`{key}`: {FORMS[kind]}"))
            else:
                good[key] = (value, number)
        if path[0] in ARRAYS and {NAME_KEY, "path"} <= good.keys():
            node, number = good[NAME_KEY]
            if nodes is not None and node not in nodes:
                problems.append((number, f"`{node}` is not a paired node"))
        if path[0] in ARRAYS:
            problems.extend(
                (line, f"missing key `{key}`") for key in ("node", "path") if key not in entries
            )
        if not problems:
            cls.record(path, [v for v, _ in entries.values()], list(entries), parsed)
        return problems

    @classmethod
    def record(
        cls, path: list[str], values: list[Any], keys: list[str], parsed: dict[str, Any]
    ) -> None:
        """Stores a good table into `parsed`.

        Args:
            path: The table's names.
            values: Its values.
            keys: Its keys, in the order of `values`.
            parsed: The result being built (updated).
        """
        record = dict(zip(keys, values, strict=True))
        if path[0] in ARRAYS:
            parsed[path[0]].append(record)
        elif path[0] == DEFAULTS:
            parsed[DEFAULTS].update(record)
        else:
            parsed.setdefault(path[0], {})[path[1]] = record
