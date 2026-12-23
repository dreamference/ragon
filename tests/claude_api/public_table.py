"""The public Claude API compatibility table, made from the conformance suite's case table.

`python tests/claude_api/public_table.py` rewrites the generated part of
`docs/reference/claude-api.md` and the whole of `docs/reference/claude-api-fields.tsv`;
`tests/test_docs_claude_api.py` is red while either differs from the case table and its rules.
"""

import sys
from collections.abc import Iterable
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tests" / name) for name in ("fixtures", "claude_api")]

from conformance import Row, Rule, load_rows, load_rules  # noqa: E402

PAGE: Final = ROOT / "docs" / "reference" / "claude-api.md"
FIELDS: Final = ROOT / "docs" / "reference" / "claude-api-fields.tsv"
BEGIN: Final = "<!-- table: begin -->\n"
END: Final = "<!-- table: end -->\n"
WORKS, PARTLY, NOT_YET, UNSUPPORTED = "Works", "Partly", "Not yet", "Not supported"
SERVED: Final = {
    "messages": "POST /v1/messages",
    "count_tokens": "POST /v1/messages/count_tokens",
    "models": "GET /v1/models",
    "model": "GET /v1/models/{model_id}",
}
Key = tuple[str, str, str]


def status(row: Row, rule: Rule) -> str:
    """What the page may claim for a row: a gap the suite records is never claimed."""
    if row.target == "not supported":
        return UNSUPPORTED
    if rule.today:
        return NOT_YET
    return WORKS if row.target == "works" else PARTLY


def combined(found: set[str]) -> str:
    """One status for several rows: the common one, else the careful one."""
    if len(found) == 1:
        return next(iter(found))
    return PARTLY if found & {WORKS, PARTLY} else NOT_YET


def statuses(rows: Iterable[Row], rules: list[Rule]) -> dict[Key, str]:
    """Every endpoint and field: (where, kind, name) and its status.

    A route the node serves is named by its route, anything else (headers, events, errors, the
    clients) by the table's own scope. A type and its beta form are one field.
    """
    found: dict[Key, set[str]] = {}
    for row in rows:
        rule = next(rule for rule in rules if rule.match(row))
        if row.place == "route":
            key = (row.scope.partition("?")[0], "route", "-")
        elif row.kind == "route":
            key = (SERVED.get(row.place, row.place), "route", "-")
        else:
            key = (SERVED.get(row.place, row.place), row.kind, row.plain)
        found.setdefault(key, set()).add(status(row, rule))
    return {key: combined(seen) for key, seen in sorted(found.items())}


def fields_file(table: dict[Key, str]) -> str:
    """The full list, one line an endpoint or field."""
    lines = ["where\tkind\tname\tstatus"]
    lines += ["\t".join((*key, value)) for key, value in table.items()]
    return "\n".join(lines) + "\n"


def top_level(table: dict[Key, str], route: str, kind: str) -> dict[str, str]:
    """The first-level fields of a route, each with the status of all below it."""
    found: dict[str, set[str]] = {}
    for (where, what, name), value in table.items():
        if where == route and what == kind:
            found.setdefault(name.split(".")[0], set()).add(value)
    return {name: combined(seen) for name, seen in sorted(found.items())}


def markdown(header: tuple[str, str], entries: Iterable[tuple[str, str]]) -> list[str]:
    """A two-column table of names and statuses."""
    lines = [f"| {header[0]} | {header[1]} |", "|---|---|"]
    lines += [f"| `{name}` | {value} |" for name, value in entries]
    return [*lines, ""]


def page_block(table: dict[Key, str]) -> str:
    """The generated part of the page."""
    served = set(SERVED.values())
    out = ["## Endpoints", ""]
    routes = {route: table[(route, "route", "-")] for route in SERVED.values()}
    out += markdown(("Served route", "Status"), routes.items())
    others = [(where, value) for (where, what, _), value in table.items() if what == "route"]
    others = [one for one in others if one[0] not in served]
    out += [f'??? note "The {len(others)} other endpoints of the reference"', ""]
    out += [f"    {line}".rstrip() for line in markdown(("Endpoint", "Status"), others)]
    for title, route in (
        ("Messages", SERVED["messages"]),
        ("Token counting", SERVED["count_tokens"]),
    ):
        out += [f"## {title}: request fields", ""]
        out += markdown(("Field", "Status"), top_level(table, route, "body").items())
    for title, kind in (
        ("Stream events", "event"),
        ("Stop reasons", "stop-reason"),
        ("Request headers", "header"),
        ("Response headers", "response-header"),
        ("Error types", "error-type"),
        ("API versions", "version"),
        ("Beta names", "beta"),
    ):
        found: dict[str, set[str]] = {}
        for (_, what, name), value in table.items():
            if what == kind:
                found.setdefault(name, set()).add(value)
        out += [f"## {title}", ""]
        out += markdown(("Name", "Status"), ((n, combined(s)) for n, s in sorted(found.items())))
    return "\n".join(out)


def rendered(page: str, table: dict[Key, str]) -> str:
    """The page with its generated part replaced."""
    head, rest = page.split(BEGIN)
    return f"{head}{BEGIN}\n{page_block(table)}\n{END}{rest.split(END)[1]}"


def main() -> None:
    """Rewrites both files."""
    table = statuses(load_rows(), load_rules())
    FIELDS.write_text(fields_file(table), encoding="utf-8")
    PAGE.write_text(rendered(PAGE.read_text(encoding="utf-8"), table), encoding="utf-8")


if __name__ == "__main__":
    main()
