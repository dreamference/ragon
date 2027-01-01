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

import picture_recipe  # noqa: E402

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
            or not picture_recipe.fits(platform, report.get("images"))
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


def markdown(
    header: str,
    entries: Iterable[tuple[str, Key]],
    table: dict[Key, str],
    proof: dict[Key, list[str]],
) -> list[str]:
    """Summarize statuses and show only platforms that observed every field in a group."""
    groups: dict[str, list[Key]] = {}
    for name, key in entries:
        groups.setdefault(name, []).append(key)
    lines = [f"| {header} | Status | Proven |", "|---|---|---|"]
    for name, keys in groups.items():
        value = combined({table[key] for key in keys})
        platforms = set(proof.get(keys[0], ()))
        for key in keys[1:]:
            platforms.intersection_update(proof.get(key, ()))
        where = ", ".join(sorted(platforms)) or "-"
        lines.append(f"| `{name}` | {value} | {where} |")
    return [*lines, ""]


def named(table: dict[Key, str], kind: str) -> list[tuple[str, Key]]:
    """The names a summary table of this kind lists, each with its key."""
    names = [(key[2], key) for key in table if key[1] == kind]
    if kind != "stop-reason":
        return names
    # The reference names some reasons only as a value of an answer's `stop_reason`.
    listed = {name for name, _ in names}
    values = ((key[2].partition("stop_reason.=")[2], key) for key in table)
    return names + list({name: key for name, key in values if name not in ("", *listed)}.items())


def page_block(table: dict[Key, str], proof: dict[Key, list[str]]) -> str:
    """The generated part of the page."""
    served = set(SERVED.values())
    out = ["## Endpoints", ""]
    routes = [(route, (route, "route", "-")) for route in SERVED.values()]
    out += markdown("Served route", routes, table, proof)
    others = [(key[0], key) for key in table if key[1] == "route" and key[0] not in served]
    out += [f'??? note "The {len(others)} other endpoints of the reference"', ""]
    out += [f"    {line}".rstrip() for line in markdown("Endpoint", others, table, proof)]
    for title, route in (
        ("Messages", SERVED["messages"]),
        ("Token counting", SERVED["count_tokens"]),
    ):
        out += [f"## {title}: request fields", ""]
        fields = ((key[2].split(".")[0], key) for key in table if key[:2] == (route, "body"))
        out += markdown("Field", fields, table, proof)
    for title, kind in (
        ("Stream events", "event"),
        ("Stop reasons", "stop-reason"),
        ("Request headers", "header"),
        ("Response headers", "response-header"),
        ("Error types", "error-type"),
        ("API versions", "version"),
        ("Beta names", "beta"),
    ):
        names = sorted(named(table, kind))
        out += [f"## {title}", ""]
        out += markdown("Name", names, table, proof)
    return "\n".join(out)


def rendered(page: str, table: dict[Key, str], proof: dict[Key, list[str]]) -> str:
    """The page with its generated part replaced."""
    head, rest = page.split(BEGIN)
    return f"{head}{BEGIN}\n{page_block(table, proof)}\n{END}{rest.split(END)[1]}"


def main() -> None:
    """Rewrites both files."""
    table = statuses(load_rows(), load_rules())
    proof = native_proof()
    FIELDS.write_text(fields_file(table, proof), encoding="utf-8")
    PAGE.write_text(rendered(PAGE.read_text(encoding="utf-8"), table, proof), encoding="utf-8")


if __name__ == "__main__":
    main()
