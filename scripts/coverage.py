"""Report recorded line, branch and mutation coverage by component."""

import argparse
import json
import os
import sys
import tomllib
from datetime import datetime
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Final

PYTHON_SUFFIX: Final = ".py"
REGISTRY: Final = Path(__file__).resolve().parents[1] / "tests/coverage/components.toml"
RUN_SCHEMA: Final = "coverage-run/1"
MUTMUT: Final = "mutmut"
CARGO_MUTANTS: Final = "cargo-mutants"
MUTATION_TOOLS: Final = {"py": MUTMUT, "rust": CARGO_MUTANTS, "ts": "stryker"}
MUTMUT_EXIT_CODES: Final = "exit_code_by_key"
CARGO_BASELINE: Final = "Baseline"
CARGO_MUTANT: Final = "Mutant"
ISO_DATE_TIME_SEPARATOR: Final = "T"
STRYKER_SCHEMA_MAJORS: Final = {"1", "2"}
REGIONS: Final = "regions"
EQUIVALENT: Final = "equivalent"
MUTANTS: Final = "mutants"
BUDGET: Final = "budget_s"
SURVIVORS: Final = "survivors"
TABLE: Final = "table"
NORMALIZE: Final = "normalize-mutation"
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


def unique_object(pairs: list[tuple[str, object]]) -> dict:
    """Reject duplicate JSON members before a later value can hide them."""
    result: dict = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON member {key!r}")
        result[key] = value
    return result


def read_json(path: Path) -> dict:
    """Read a report object with strict member names."""
    data = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    if not isinstance(data, dict):
        raise ValueError("expected a JSON object")
    return data


def registered_components(registry: dict) -> dict[str, dict]:
    """Collect components from the language registries."""
    return {name: spec for section in registry.values() for name, spec in section.items()}


def register_rows(rows: list[dict], components: dict[str, dict]) -> None:
    """Add missing registered rows and move split files out of their package rows."""
    by_id = {row["id"]: row for row in rows}
    if len(by_id) != len(rows):
        raise ValueError("duplicate coverage component row")
    for name, spec in components.items():
        if name not in by_id:
            by_id[name] = {"id": name, "files": [], "totals": None, "mutation": None}
            rows.append(by_id[name])
        by_id[name]["class"] = spec["class"]
    for name, spec in components.items():
        if (parent_id := spec.get("parent")) is None:
            continue
        parent = by_id[parent_id]
        child = by_id[name]
        paths = spec["paths"]
        moved = [file for file in parent["files"] if file["path"] in paths]
        if not moved:
            continue
        if child["files"]:
            raise ValueError(f"split coverage already exists for {name}")
        parent["files"] = [file for file in parent["files"] if file["path"] not in paths]
        child["files"] = moved
        metric = REGIONS if REGIONS in parent["totals"] else "branches"
        for row in (parent, child):
            row["totals"] = totals(row["files"], True, metric)


def add_mutation(rows: list[dict], run: dict) -> None:
    """Score one normalized run with timeouts separate from assertion kills.

    The producer resolves equivalents and records only runnable mutants in the
    killed, survived and timeout counts. Totals for generated mutants may also
    include equivalent and non-compiling mutants.
    """
    if run["schema"] != RUN_SCHEMA:
        raise ValueError(f"expected mutation input with schema {RUN_SCHEMA}")
    by_id = {row["id"]: row for row in rows}
    seen = set()
    records = run["components"]
    if not isinstance(records, list):
        raise ValueError("expected mutation components as an array")
    for record in records:
        if not isinstance(record, dict) or not isinstance(record.get("id"), str):
            raise ValueError("expected a mutation component record with a string id")
        name = record["id"]
        if name in seen:
            raise ValueError(f"duplicate mutation measurement for {name}")
        if name not in by_id:
            raise ValueError(f"unregistered mutation component {name}")
        seen.add(name)
        mutation = record["mutation"]
        if mutation is None:
            continue
        if not isinstance(mutation, dict):
            raise ValueError(f"expected a mutation object or null for {name}")
        tool = mutation["tool"]
        scope = mutation["scope"]
        if tool != MUTATION_TOOLS.get(name.split(":", 1)[0]) or scope not in MUTATION_SCOPES:
            raise ValueError(f"invalid mutation tool or scope for {name}")
        killed = count(mutation, "killed")
        survived = count(mutation, "survived")
        timeout = count(mutation, "timeout")
        sample = killed + survived + timeout
        validate_optional_counts(mutation, sample, survived)
        by_id[name]["mutation"] = {
            "tool": tool,
            "scope": scope,
            "killed": killed,
            "survived": survived,
            "timeout": timeout,
            "sample": sample,
            "score": (killed + timeout) / sample if sample else None,
        }


def validate_optional_counts(mutation: dict, sample: int, survived: int) -> None:
    """Check optional counts against the scored sample."""
    equivalent = count(mutation, EQUIVALENT) if EQUIVALENT in mutation else 0
    if MUTANTS in mutation and count(mutation, MUTANTS) < sample + equivalent:
        raise ValueError("mutants must cover killed, survived, timeout and equivalent counts")
    if BUDGET in mutation:
        count(mutation, BUDGET)
    if SURVIVORS in mutation:
        validate_survivors(mutation, survived)


def validate_survivors(mutation: dict, survived: int) -> None:
    """Validate an optional survivor count or the spec's survivor descriptors."""
    survivors = mutation["survivors"]
    if isinstance(survivors, list):
        for survivor in survivors:
            if (
                not isinstance(survivor, dict)
                or not isinstance(survivor.get("path"), str)
                or not isinstance(survivor.get("operator"), str)
                or count(survivor, "line") < 1
            ):
                raise ValueError("invalid survivor descriptor")
        size = len(survivors)
    else:
        size = count(mutation, "survivors")
    if size > survived:
        raise ValueError("survivors exceeds survived count")


def mutmut_cicd_counts(report: dict) -> dict:
    """Read a complete mutmut CI stats export for the configured source scope."""
    counts = {
        "killed": count(report, "killed"),
        "survived": count(report, "survived") + count(report, "no_tests"),
        "timeout": count(report, "timeout"),
    }
    unscored = {
        key: count(report, key)
        for key in ("check_was_interrupted_by_user", "suspicious", "segfault", "skipped")
    }
    total = count(report, "total")
    if sum(counts.values()) + sum(unscored.values()) != total:
        raise ValueError("mutmut CI stats counts do not match total")
    incomplete = [key for key, value in unscored.items() if value]
    if incomplete:
        raise ValueError(f"incomplete mutmut CI stats: {', '.join(incomplete)}")
    return {**counts, "mutants": total}


def mutation_counts(report: dict, tool: str) -> dict:
    """Read counts from a pre-scoped mutmut 3, cargo-mutants or StrykerJS report."""
    if tool == MUTMUT and MUTMUT_EXIT_CODES not in report:
        return mutmut_cicd_counts(report)

    if tool == MUTMUT:
        codes = report[MUTMUT_EXIT_CODES]
        if not isinstance(codes, dict):
            raise ValueError("expected a mutmut exit_code_by_key object")
        statuses = {
            0: "survived",
            1: "killed",
            3: "killed",
            5: "survived",
            33: "survived",
            34: None,
            36: "timeout",
            37: None,
            -24: "timeout",
            24: "timeout",
            152: "timeout",
            255: "timeout",
        }
        # A scoped mutmut run leaves unselected mutants at null.
        outcomes = [
            statuses[code] for code in codes.values() if code is not None and type(code) is int
        ]
        if len(outcomes) != sum(code is not None for code in codes.values()):
            raise ValueError("invalid mutmut exit code")
        if codes and not outcomes:
            raise ValueError("mutmut report has no recorded outcomes")
    elif tool == CARGO_MUTANTS:
        outcomes = cargo_mutation_outcomes(report)
    else:
        outcomes = stryker_mutation_outcomes(report)
    return {
        "killed": outcomes.count("killed"),
        "survived": outcomes.count("survived"),
        "timeout": outcomes.count("timeout"),
        "mutants": len(outcomes),
    }


def cargo_mutation_outcomes(report: dict) -> list[str | None]:
    """Read cargo-mutants outcomes.json and require a successful baseline."""
    end_time = report.get("end_time")
    if (
        not isinstance(end_time, str)
        or ISO_DATE_TIME_SEPARATOR not in end_time
        or datetime.fromisoformat(end_time).tzinfo is None
    ):
        raise ValueError("expected a completed cargo-mutants run with an end_time timestamp")
    records = report["outcomes"]
    if not isinstance(records, list):
        raise ValueError("expected a cargo-mutants outcomes array")
    statuses = {
        "CaughtMutant": "killed",
        "MissedMutant": "survived",
        "Timeout": "timeout",
        "Unviable": None,
    }
    outcomes = []
    baseline = []
    for record in records:
        if record["scenario"] == CARGO_BASELINE:
            baseline.append(record["summary"])
        elif isinstance(record["scenario"], dict) and CARGO_MUTANT in record["scenario"]:
            outcomes.append(statuses[record["summary"]])
        else:
            raise ValueError("invalid cargo-mutants scenario")
    if baseline != ["Success"] or len(outcomes) != count(report, "total_mutants"):
        raise ValueError("expected a completed cargo-mutants run with a successful baseline")
    for key, outcome in (
        ("caught", "killed"),
        ("missed", "survived"),
        ("timeout", "timeout"),
        ("unviable", None),
    ):
        if key in report and count(report, key) != outcomes.count(outcome):
            raise ValueError(f"cargo-mutants {key} count does not match outcomes")
    return outcomes


def stryker_mutation_outcomes(report: dict) -> list[str | None]:
    """Read mutant statuses from a StrykerJS JSON reporter result."""
    if report["schemaVersion"].split(".", 1)[0] not in STRYKER_SCHEMA_MAJORS:
        raise ValueError("unsupported Stryker report schemaVersion")
    statuses = {
        "Killed": "killed",
        "Survived": "survived",
        "NoCoverage": "survived",
        "Timeout": "timeout",
        "CompileError": None,
        "RuntimeError": None,
        "Ignored": None,
    }
    outcomes = []
    seen = set()
    for file in report["files"].values():
        if not isinstance(file["mutants"], list):
            raise ValueError("expected a Stryker mutants array")
        for mutant in file["mutants"]:
            identity = mutant["id"]
            if not isinstance(identity, str) or identity in seen:
                raise ValueError("missing or duplicate Stryker mutant id")
            seen.add(identity)
            outcomes.append(statuses[mutant["status"]])
    return outcomes


def normalize_mutation(args: argparse.Namespace, components: dict[str, dict]) -> dict:
    """Convert native reports into a run accepted by the table command."""
    records = []
    for name, path in args.report:
        if name not in components:
            raise ValueError(f"unregistered mutation component {name}")
        tool = MUTATION_TOOLS[name.split(":", 1)[0]]
        counts = mutation_counts(read_json(Path(path)), tool)
        records.append({"id": name, "mutation": {"tool": tool, "scope": args.scope, **counts}})
    run = {"schema": RUN_SCHEMA, "run_id": args.run_id, "components": records}
    rows: list[dict] = []
    register_rows(rows, components)
    add_mutation(rows, run)
    return run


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


def totals(files: list[dict], branch_run: bool, metric: str = "branches") -> dict | None:
    """Sum raw counts so each executable line and arc has the same weight."""
    if not files:
        return None
    result = {key: sum(file[key] for file in files) for key in ("lines", "lines_covered")}
    for key in (metric, f"{metric}_covered"):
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
    commands = parser.add_subparsers(dest="command", required=True)
    table = commands.add_parser(TABLE)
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
    normalize = commands.add_parser(NORMALIZE, help="convert scoped native reports")
    normalize.add_argument("--scope", required=True, choices=sorted(MUTATION_SCOPES))
    normalize.add_argument("--run-id", required=True)
    normalize.add_argument(
        "--report",
        action="append",
        nargs=2,
        metavar=("COMPONENT", "PATH"),
        required=True,
        help="one pre-scoped mutmut .meta or CI stats, cargo-mutants outcomes.json, "
        "or Stryker JSON report per component",
    )
    args = parser.parse_args()
    if args.command == TABLE and args.python_json is None and args.mutation_json is None:
        table.error("supply --python-json or --mutation-json")
    try:
        registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))
        components = registered_components(registry)
        if args.command == NORMALIZE:
            json.dump(normalize_mutation(args, components), sys.stdout, indent=2)
            sys.stdout.write("\n")
            return
        data = read_json(args.python_json) if args.python_json else None
        rows = component_rows(data, registry["python"])
        register_rows(rows, components)
        if args.mutation_json:
            add_mutation(rows, read_json(args.mutation_json))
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
