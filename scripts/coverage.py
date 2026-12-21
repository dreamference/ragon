"""Report recorded line, branch and mutation coverage by component."""

import argparse
import json
import os
import sys
import tomllib
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Final

PYTHON_SUFFIX: Final = ".py"
REGISTRY: Final = Path(__file__).resolve().parents[1] / "tests/coverage/components.toml"
RUN_SCHEMA: Final = "coverage-run/1"
MUTATION_TOOLS: Final = {"py": "mutmut", "rs": "cargo-mutants", "ts": "stryker"}
MUTATION_SCOPES: Final = {"diff", "sample", "full"}


def component_for(path: PurePosixPath, owners: dict[str, str]) -> str | None:
    """Resolve exact files, direct-child globs and then the nearest directory."""
    if path.suffix != PYTHON_SUFFIX:
        return None
    if str(path) in owners:
        return owners[str(path)]
    direct = owners.get(str(path.parent / "*.py"))
    if direct:
        return direct
    for parent in path.parents:
        if found := owners.get(f"{parent}/"):
            return found
    return None


def count(summary: dict, key: str) -> int:
    """Require a measured count, including a genuine zero."""
    value = summary[key]
    if type(value) is not int or value < 0:
        raise ValueError(f"invalid coverage count for {key}")
    return value


def component_rows(data: dict | None, registry: dict) -> list[dict]:
    """Aggregate only files in this input. Absent measurements remain null."""
    owners = {pattern: name for name, spec in registry.items() for pattern in spec["paths"]}
    files: dict[str, list[dict]] = {name: [] for name in registry}
    if data is None:
        data = {"meta": {"branch_coverage": False}, "files": {}}
    branch_run = data["meta"]["branch_coverage"]
    if type(branch_run) is not bool:
        raise ValueError("meta.branch_coverage must be a boolean")
    seen = set()
    for raw, record in data["files"].items():
        path = PurePosixPath(raw.replace("\\", "/"))
        if path.is_absolute() or PureWindowsPath(raw).drive or os.pardir in path.parts:
            raise ValueError("expected repository-relative file paths")
        name = component_for(path, owners)
        if name is None:
            continue
        if path in seen:
            raise ValueError(f"duplicate coverage for {path}")
        seen.add(path)
        files[name].append(file_counts(path, record, branch_run))
    return [
        {
            "id": name,
            "class": spec["class"],
            "files": files[name],
            "totals": totals(files[name], branch_run),
            "mutation": None,
        }
        for name, spec in registry.items()
    ]


def add_mutation(rows: list[dict], run: dict, components: dict[str, str]) -> None:
    """Score one normalized run with timeouts separate from assertion kills.

    The producer resolves equivalents and records only runnable mutants in the
    killed, survived and timeout counts. Totals for generated mutants may also
    include equivalent and non-compiling mutants.
    """
    if run["schema"] != RUN_SCHEMA:
        raise ValueError(f"expected mutation input with schema {RUN_SCHEMA}")
    for name, category in components.items():
        rows.append({"id": name, "class": category, "files": [], "totals": None, "mutation": None})
    by_id = {row["id"]: row for row in rows}
    seen = set()
    records = run["components"]
    if not isinstance(records, list):
        raise ValueError("expected mutation components as an array")
    for record in records:
        mutation = record.get("mutation")
        if mutation is None:
            continue
        name = record["id"]
        if name in seen:
            raise ValueError(f"duplicate mutation measurement for {name}")
        if name not in by_id:
            raise ValueError(f"unregistered mutation component {name}")
        seen.add(name)
        tool = mutation["tool"]
        scope = mutation["scope"]
        if tool != MUTATION_TOOLS[name.split(":", 1)[0]] or scope not in MUTATION_SCOPES:
            raise ValueError(f"invalid mutation tool or scope for {name}")
        killed = count(mutation, "killed")
        survived = count(mutation, "survived")
        timeout = count(mutation, "timeout")
        sample = killed + survived + timeout
        by_id[name]["mutation"] = {
            "tool": tool,
            "scope": scope,
            "killed": killed,
            "survived": survived,
            "timeout": timeout,
            "sample": sample,
            "score": (killed + timeout) / sample if sample else None,
        }


def file_counts(path: PurePosixPath, record: dict, branch_run: bool) -> dict:
    """Extract executable statement counts and, when measured, branch arcs."""
    summary = record["summary"]
    lines = count(summary, "num_statements")
    covered = count(summary, "covered_lines")
    branches = count(summary, "num_branches") if branch_run else None
    covered_branches = count(summary, "covered_branches") if branch_run else None
    if covered > lines or (
        branches is not None and covered_branches is not None and covered_branches > branches
    ):
        raise ValueError(f"covered count exceeds total for {path}")
    return {
        "path": str(path),
        "lines": lines,
        "lines_covered": covered,
        "branches": branches,
        "branches_covered": covered_branches,
        "uncovered_lines": record["missing_lines"],
        "uncovered_branches": record["missing_branches"] if branch_run else None,
    }


def totals(files: list[dict], branch_run: bool) -> dict | None:
    """Sum raw counts so each executable line and arc has the same weight."""
    if not files:
        return None
    result = {key: sum(file[key] for file in files) for key in ("lines", "lines_covered")}
    for key in ("branches", "branches_covered"):
        result[key] = sum(file[key] for file in files) if branch_run else None
    return result


def ratio(covered: int | None, total: int | None) -> str:
    """Render the numerator and denominator, including measured empty sets."""
    if total is None or covered is None:
        return "unknown"
    if total == 0:
        return "0/0 (n/a)"
    return f"{covered}/{total} ({100 * covered / total:.1f}%)"


def main() -> None:
    """Print a table or its machine-readable component rows."""
    parser = argparse.ArgumentParser(description=__doc__)
    table = parser.add_subparsers(dest="command", required=True).add_parser("table")
    table.add_argument(
        "--python-json",
        type=Path,
        help="coverage json output from the repository root",
    )
    table.add_argument(
        "--mutation-json",
        type=Path,
        help="coverage-run/1 JSON with separate killed, survived and timeout counts",
    )
    table.add_argument(
        "--json", action="store_true", help="include per-file counts and missing lines and arcs"
    )
    args = parser.parse_args()
    if args.python_json is None and args.mutation_json is None:
        table.error("supply --python-json or --mutation-json")
    try:
        registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))
        data = (
            json.loads(args.python_json.read_text(encoding="utf-8")) if args.python_json else None
        )
        if args.python_json and not isinstance(data, dict):
            raise ValueError("expected a coverage.py JSON object")
        rows = component_rows(data, registry["python"])
        if args.mutation_json:
            run = json.loads(args.mutation_json.read_text(encoding="utf-8"))
            add_mutation(rows, run, registry["mutation_only"])
    except (OSError, KeyError, ValueError, TypeError, AttributeError) as error:
        parser.exit(2, f"invalid coverage input: {error}\n")
    if args.json:
        scope = "reported Python files"
        if args.mutation_json:
            scope = (
                "reported Python files and mutation components"
                if args.python_json
                else "reported mutation components"
            )
        json.dump({"scope": scope, "components": rows}, sys.stdout, indent=2)
        sys.stdout.write("\n")
        return
    sys.stdout.write(
        "Component\tReported files\tLines (covered/total)\tBranches (covered/total)"
        "\tCan-it-fail (killed/sample)\n"
    )
    for row in rows:
        totals = row["totals"] or {}
        lines = ratio(totals.get("lines_covered"), totals.get("lines"))
        branches = ratio(totals.get("branches_covered"), totals.get("branches"))
        mutation = row["mutation"]
        score = "unknown"
        if mutation is not None:
            score = ratio(mutation["killed"] + mutation["timeout"], mutation["sample"])
        sys.stdout.write(f"{row['id']}\t{len(row['files'])}\t{lines}\t{branches}\t{score}\n")


if __name__ == "__main__":
    main()
