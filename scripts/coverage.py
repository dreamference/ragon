"""Report coverage.py JSON by component, offline, using repository-relative paths."""

import argparse
import json
import os
import sys
import tomllib
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Final

PYTHON_SUFFIX: Final = ".py"
REGISTRY: Final = Path(__file__).resolve().parents[1] / "tests/coverage/components.toml"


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


def component_rows(data: dict) -> list[dict]:
    """Aggregate only files in this input. Absent measurements remain null."""
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))["python"]
    owners = {pattern: name for name, spec in registry.items() for pattern in spec["paths"]}
    files: dict[str, list[dict]] = {name: [] for name in registry}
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
        required=True,
        type=Path,
        help="coverage json output from the repository root",
    )
    table.add_argument(
        "--json", action="store_true", help="include per-file counts and missing lines and arcs"
    )
    args = parser.parse_args()
    try:
        rows = component_rows(json.loads(args.python_json.read_text(encoding="utf-8")))
    except (OSError, KeyError, ValueError, TypeError, AttributeError) as error:
        parser.exit(2, f"invalid coverage input: {error}\n")
    if args.json:
        json.dump({"scope": "reported Python files", "components": rows}, sys.stdout, indent=2)
        sys.stdout.write("\n")
        return
    sys.stdout.write(
        "Component\tReported files\tLines (covered/total)\tBranches (covered/total)\tMutation\n"
    )
    for row in rows:
        totals = row["totals"] or {}
        lines = ratio(totals.get("lines_covered"), totals.get("lines"))
        branches = ratio(totals.get("branches_covered"), totals.get("branches"))
        sys.stdout.write(f"{row['id']}\t{len(row['files'])}\t{lines}\t{branches}\tunknown\n")


if __name__ == "__main__":
    main()
