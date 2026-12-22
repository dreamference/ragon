"""Report coverage.py and cargo-llvm-cov measurements by component, offline."""

import argparse
import json
import os
import sys
import tomllib
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Final

PYTHON_SUFFIX: Final = ".py"
RUST_SUFFIX: Final = ".rs"
LLVM_EXPORT: Final = "llvm.coverage.json.export"
BRANCHES: Final = "branches"
REGIONS: Final = "regions"
ROOT: Final = Path(__file__).resolve().parents[1]
REGISTRY: Final = ROOT / "tests/coverage/components.toml"
RUST_ROOT: Final = ROOT / "ragon-rs"
RUST_EXCLUSIONS: Final = {"ragon-test-home-macros": "test helper"}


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


def totals(files: list[dict], branch_run: bool, metric: str = BRANCHES) -> dict | None:
    """Sum raw counts so each executable line and arc has the same weight."""
    if not files:
        return None
    result = {key: sum(file[key] for file in files) for key in ("lines", "lines_covered")}
    for key in (metric, f"{metric}_covered"):
        result[key] = sum(file[key] for file in files) if branch_run else None
    return result


def rust_rows(reports: Path, source_root: PurePosixPath, metric: str) -> list[dict]:
    """Read one cargo-llvm-cov JSON export per crate in the checkout."""
    manifests = (RUST_ROOT / "Cargo.toml", *RUST_ROOT.glob("*/Cargo.toml"))
    crates = {}
    for manifest in manifests:
        package = tomllib.loads(manifest.read_text(encoding="utf-8")).get("package")
        if package is not None:
            crates[package["name"]] = manifest.parent.relative_to(RUST_ROOT)

    missing = sorted(
        name
        for name in crates
        if name not in RUST_EXCLUSIONS and not (reports / f"{name}.json").is_file()
    )
    if missing:
        raise ValueError(f"missing Rust coverage reports: {', '.join(missing)}")

    rows = []
    for name, directory in sorted(crates.items()):
        exclusion = RUST_EXCLUSIONS.get(name)
        files = []
        if exclusion is None:
            data = json.loads((reports / f"{name}.json").read_text(encoding="utf-8"))
            files = rust_file_counts(data, source_root / directory / "src", metric)
            if not files:
                raise ValueError(
                    f"no Rust source coverage for {name} under {source_root / directory}"
                )
        rows.append(
            {
                "id": f"rust:{name}",
                "files": files,
                "totals": totals(files, True, metric),
                "mutation": None,
                "exclusion": exclusion,
            }
        )
    return rows


def rust_file_counts(data: dict, source: PurePosixPath, metric: str) -> list[dict]:
    """Extract source summaries for this crate, excluding other crates and tests."""
    if data["type"] != LLVM_EXPORT or len(data["data"]) != 1:
        raise ValueError("expected a single LLVM coverage export")
    files = []
    seen = set()
    for record in data["data"][0]["files"]:
        filename = PurePosixPath(record["filename"].replace("\\", "/"))
        if filename.suffix != RUST_SUFFIX or not filename.is_relative_to(source):
            continue
        path = filename.relative_to(source)
        if os.pardir in path.parts or path in seen:
            raise ValueError(f"invalid or duplicate Rust source path: {path}")
        seen.add(path)
        file = {
            "path": str(PurePosixPath("src") / path),
            "uncovered_lines": None,
            "uncovered_branches": None,
        }
        for key in ("lines", metric):
            summary = record["summary"][key]
            total = count(summary, "count")
            covered = count(summary, "covered")
            if covered > total:
                raise ValueError(f"covered {key} exceeds total for {path}")
            file[key] = total
            file[f"{key}_covered"] = covered
        files.append(file)
    return files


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
        "--rust-json", type=Path, help="directory of cargo-llvm-cov <crate>.json exports"
    )
    table.add_argument(
        "--rust-source-root",
        type=PurePosixPath,
        default=PurePosixPath("ragon-rs"),
        help="Ragon Rust source root as recorded in the Rust exports (default: ragon-rs)",
    )
    table.add_argument(
        "--rust-metric",
        choices=(REGIONS, BRANCHES),
        default=REGIONS,
        help="select branches only for reports generated with cargo llvm-cov --branch",
    )
    table.add_argument(
        "--json", action="store_true", help="include per-file counts and missing lines and arcs"
    )
    args = parser.parse_args()
    if args.python_json is None and args.rust_json is None:
        table.error("supply --python-json, --rust-json, or both")
    rows = []
    scopes = []
    try:
        if args.python_json is not None:
            rows.extend(component_rows(json.loads(args.python_json.read_text(encoding="utf-8"))))
            scopes.append("reported Python files")
        if args.rust_json is not None:
            rows.extend(rust_rows(args.rust_json, args.rust_source_root, args.rust_metric))
            scopes.append(f"reported Rust files ({args.rust_metric})")
    except (OSError, KeyError, ValueError, TypeError, AttributeError) as error:
        parser.exit(2, f"invalid coverage input: {error}\n")
    if args.json:
        json.dump({"scope": " and ".join(scopes), "components": rows}, sys.stdout, indent=2)
        sys.stdout.write("\n")
        return
    metric_label = "Branches"
    if args.rust_json is not None and args.rust_metric == REGIONS:
        metric_label = (
            "Rust regions" if args.python_json is None else "Python branches / Rust regions"
        )
    sys.stdout.write(
        f"Component\tReported files\tLines (covered/total)\t{metric_label} (covered/total)\tMutation\n"
    )
    for row in rows:
        counts = row["totals"] or {}
        metric = args.rust_metric if row["id"].startswith("rust:") else BRANCHES
        exclusion = row.get("exclusion")
        lines = "excluded" if exclusion else ratio(counts.get("lines_covered"), counts.get("lines"))
        secondary = (
            "excluded" if exclusion else ratio(counts.get(f"{metric}_covered"), counts.get(metric))
        )
        sys.stdout.write(f"{row['id']}\t{len(row['files'])}\t{lines}\t{secondary}\tunknown\n")


if __name__ == "__main__":
    main()
