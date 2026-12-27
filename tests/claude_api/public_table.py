"""The public Claude API compatibility table, made from the conformance suite's case table.

`python tests/claude_api/public_table.py` rewrites the generated part of
`docs/reference/claude-api.md` and the whole of `docs/reference/claude-api-fields.tsv`;
`tests/test_docs_claude_api.py` is red while either differs from the case table and its rules.

For a release, keep the approved native reports from that candidate in
`tests/claude_api/node-runs/<platform>.json`. Produce each on the enrolled platform with
`scripts/claude_conformance_node.py --platform <platform> --counts 100 --out <platform>.json`.
Archive the gate head, engine build, model and switch-off control with each run. Regenerate
the table after collecting the reports. Start each release with its own set of reports.
"""

import hashlib
import json
import sys
from collections.abc import Iterable
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tests" / name) for name in ("fixtures", "claude_api")]

from conformance import FIXTURES, RULES, Row, Rule, load_rows, load_rules  # noqa: E402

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


PLATFORMS: Final = ("dgx-spark", "linux-amd", "linux-rtx", "windows-amd", "windows-rtx", "macos")
NODE_RUNS: Final = Path(__file__).with_name("node-runs")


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


def field_key(row: Row) -> Key:
    """Identify the published field that groups these case-table rows."""
    if row.place == "route":
        return row.scope.partition("?")[0], "route", "-"
    where = SERVED.get(row.place, row.place)
    return (where, "route", "-") if row.kind == "route" else (where, row.kind, row.plain)


def inventory_digest() -> str:
    """Identify the case inventory and rules a native run actually exercised."""
    files = (FIXTURES / "cases.tsv", FIXTURES / "scopes.tsv", RULES)
    digest = hashlib.sha256()
    for path in files:
        # Windows checkouts may use CRLF for the same Git contents.
        data = path.read_text(encoding="utf-8").encode("utf-8")
        digest.update(hashlib.sha256(data).digest())
    return digest.hexdigest()


def statuses(rows: Iterable[Row], rules: list[Rule]) -> dict[Key, str]:
    """Every endpoint and field: (where, kind, name) and its status.

    A route the node serves is named by its route, anything else (headers, events, errors, the
    clients) by the table's own scope. A type and its beta form are one field.
    """
    found: dict[Key, set[str]] = {}
    for row in rows:
        rule = next(rule for rule in rules if rule.match(row))
        key = field_key(row)
        found.setdefault(key, set()).add(status(row, rule))
    return {key: combined(seen) for key, seen in sorted(found.items())}


def native_proof(directory: Path = NODE_RUNS) -> dict[Key, list[str]]:
    """Read the approved native reports for this release. An older aggregate cannot name fields."""
    proven: dict[Key, list[str]] = {}
    paths = sorted(directory.glob("*.json"))
    if not paths:
        return proven
    row_count = len(load_rows())
    fingerprint = inventory_digest()
    for path in paths:
        report = json.loads(path.read_text(encoding="utf-8"))
        platform = report["platform"]
        checks = report["checks"]
        if (
            platform not in PLATFORMS
            or path.stem != platform
            or report["inventory_sha256"] != fingerprint
            or sum(report["rows"].values()) != row_count
            or report["rows"].get("disagree", 0)
            or not report["rows"].get("agree", 0)
            or not report["observed_fields"]
            or report["disagreements"]
            or checks.keys()
            != {
                "a text answer",
                "a forced tool gets a fitting input",
                "the token limit is kept and reported",
                "a stop sequence is reported",
                "a thinking block verifies on its way back",
                "the token count is the engine's (100 prompts)",
            }
            or any(checks.values())
        ):
            raise ValueError(
                f"{path.name}: incomplete, failed or mismatched native conformance run"
            )
        for where, kind, name in report["observed_fields"]:
            proven.setdefault((where, kind, name), []).append(platform)
    return proven


def fields_file(table: dict[Key, str], proof: dict[Key, list[str]]) -> str:
    """The full list, with native coverage only for fields observed in every constituent case."""
    lines = ["where\tkind\tname\tstatus\tproven"]
    for key, value in table.items():
        lines.append("\t".join((*key, value, ", ".join(proof.get(key, ())) or "-")))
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
    FIELDS.write_text(fields_file(table, native_proof()), encoding="utf-8")
    PAGE.write_text(rendered(PAGE.read_text(encoding="utf-8"), table), encoding="utf-8")


if __name__ == "__main__":
    main()
