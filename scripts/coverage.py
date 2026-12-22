"""Report coverage.py and cargo-llvm-cov measurements by component, offline."""

import argparse
import json
import os
import sys
import tomllib
from dataclasses import dataclass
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
TS_TOTAL: Final = "total"
TS_ROOT_KEY: Final = "root"
DIRECTORY_TAILS: Final = ("", os.curdir, os.pardir)
COUNT_KEYS: Final = ("lines", "lines_covered", "branches", "branches_covered")


@dataclass(frozen=True)
class TsPackageScope:
    """Configured TypeScript coverage scope for one Vitest package."""

    package: str
    root: PurePosixPath
    source: PurePosixPath
    extensions: tuple[str, ...]
    exclude_suffixes: tuple[str, ...] = ()
    exclude_dirs: tuple[PurePosixPath, ...] = ()

    @classmethod
    def from_spec(cls, package: str, spec: dict) -> "TsPackageScope":
        """Build a package coverage scope from its `components.toml` table entry."""
        return cls(
            package=package,
            root=PurePosixPath(spec[TS_ROOT_KEY]),
            source=PurePosixPath(spec["source"]),
            extensions=tuple(spec["extensions"]),
            exclude_suffixes=tuple(spec.get("exclude_suffixes", ())),
            exclude_dirs=tuple(PurePosixPath(d) for d in spec.get("exclude_dirs", ())),
        )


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


def one_line(message: str) -> str:
    """Escape controls, line breaks and other unprintables so report text stays inert in a log."""
    return "".join(
        char if char.isprintable() else char.encode("unicode_escape").decode("ascii")
        for char in message
    )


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


def rust_specs(packages: list[str]) -> dict[str, dict]:
    """Require a registered class for every discovered whole package."""
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))["rust"]
    specs = {}
    for name in packages:
        component = f"rust:{name}"
        spec = registry.get(component)
        if spec is None or spec.get("package") != name or spec.get("parent") is not None:
            raise ValueError(f"unregistered Rust crate: {name}")
        if spec.get("class") not in ("S", "P", "T"):
            raise ValueError(f"invalid class for {component}")
        exclusion = spec.get("exclusion")
        if exclusion is not None and not (isinstance(exclusion, str) and exclusion.strip()):
            raise ValueError(f"invalid exclusion for {component}")
        specs[name] = spec

    return specs


def rust_rows(reports: Path, source_root: PurePosixPath, metric: str) -> list[dict]:
    """Read one cargo-llvm-cov JSON export per crate in the checkout."""
    manifests = (RUST_ROOT / "Cargo.toml", *RUST_ROOT.glob("*/Cargo.toml"))
    crates = {}
    for manifest in manifests:
        package = tomllib.loads(manifest.read_text(encoding="utf-8")).get("package")
        if package is not None:
            crates[package["name"]] = manifest.parent.relative_to(RUST_ROOT)

    specs = rust_specs(sorted(crates))

    missing = sorted(
        name
        for name in crates
        if specs[name].get("exclusion") is None and not (reports / f"{name}.json").is_file()
    )
    if missing:
        raise ValueError(f"missing Rust coverage reports: {', '.join(missing)}")

    rows = []
    for name, directory in sorted(crates.items()):
        spec = specs[name]
        exclusion = spec.get("exclusion")
        files = []
        if exclusion is None:
            data = json.loads(
                (reports / f"{name}.json").read_text(encoding="utf-8"),
                object_pairs_hook=unique_json_object,
            )
            files = rust_file_counts(data, source_root / directory / "src", metric)
            if not files:
                raise ValueError(
                    f"no Rust source coverage for {name} under {source_root / directory}"
                )
        rows.append(
            {
                "id": f"rust:{name}",
                "class": spec["class"],
                "files": files,
                "totals": totals(files, True, metric),
                "mutation": None,
                "exclusion": exclusion,
            }
        )
    return rows


def unique_json_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    """Reject duplicate keys before decoding loses the earlier value."""
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def unique_object(pairs: list[tuple[str, object]]) -> dict:
    """Json object hook that refuses repeated member names instead of keeping the last one."""
    result: dict = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"repeated member {key!r} in the report")
        result[key] = value
    return result


def recorded_path(raw: str) -> PurePosixPath:
    """Compare recorded paths consistently across the recording and replay hosts."""
    path = PurePosixPath(raw.replace("\\", "/"))
    if os.pardir in path.parts:
        raise ValueError(f"invalid Rust path with parent segment: {raw}")
    return path


def llvm_files(data: dict) -> dict[PurePosixPath, dict]:
    """Validate the coverage export and index its files by recording path."""
    exports = data["data"]
    if data["type"] != LLVM_EXPORT or not isinstance(exports, list) or len(exports) != 1:
        raise ValueError("expected a single LLVM coverage export")
    records = exports[0]["files"]
    if not isinstance(records, list):
        raise ValueError("expected an LLVM coverage file list")
    by_path = {}
    for record in records:
        raw = record["filename"]
        filename = recorded_path(raw)
        if not filename.name or raw.endswith(("/", "\\", "/.", "\\.")):
            raise ValueError(f"expected a Rust report file path: {raw}")
        if filename in by_path:
            raise ValueError(f"duplicate Rust report file path: {filename}")
        by_path[filename] = record
    for filename in by_path:
        if any(parent in by_path for parent in filename.parents):
            raise ValueError(f"Rust report file path has a file ancestor: {filename}")

    return by_path


def rust_file_counts(data: dict, source: PurePosixPath, metric: str) -> list[dict]:
    """Extract source summaries for this crate, excluding other crates and tests."""
    files = []
    for filename, record in llvm_files(data).items():
        if filename.suffix != RUST_SUFFIX or not filename.is_relative_to(source):
            continue
        path = filename.relative_to(source)
        file: dict = {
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


def ts_count(entry: object, key: str, path: str) -> tuple[int, int]:
    """Read (covered, total) from one vitest json-summary metric, rejecting any malformed value."""
    if not isinstance(entry, dict) or not isinstance(entry.get(key), dict):
        raise ValueError(f"missing {key} metric for {path}")
    metric = entry[key]
    total = count(metric, "total")
    covered = count(metric, "covered")
    if covered > total:
        raise ValueError(f"covered count exceeds total for {path}")
    return covered, total


def parse_ts_file_path(raw: str) -> tuple[PurePosixPath, bool]:
    """Normalize slashes and classify a report file path, rejecting directory or `..` spellings."""
    normalized = raw.replace("\\", "/")
    if not raw or normalized.split("/")[-1] in DIRECTORY_TAILS:
        raise ValueError(f"expected a file path, got {raw!r}")
    path = PurePosixPath(normalized)
    if os.pardir in path.parts:
        raise ValueError("expected paths without parent segments")
    return path, path.is_absolute() or PureWindowsPath(raw).is_absolute()


def ts_package_candidates(
    path: PurePosixPath, root: PurePosixPath, source: PurePosixPath
) -> tuple[PurePosixPath, ...]:
    """All candidate absolute package directories in `path` that contain a covered source file."""
    parts = path.parts
    prefix = (*root.parts, *source.parts)
    limit = len(parts) - len(prefix)
    return tuple(
        PurePosixPath(*parts[: at + len(root.parts)])
        for at in range(1, limit)
        if parts[at : at + len(prefix)] == prefix
    )


def parse_ts_package_root(raw: str, root: PurePosixPath) -> PurePosixPath:
    """Validate an explicit absolute package directory ending with `root`."""
    normalized = raw.replace("\\", "/").rstrip("/")
    if not normalized or any(seg in (os.curdir, os.pardir) for seg in normalized.split("/")):
        raise ValueError(f"invalid package directory {raw!r}")
    path = PurePosixPath(normalized)
    if not (path.is_absolute() or PureWindowsPath(raw).is_absolute()):
        raise ValueError(f"expected an absolute package directory, got {raw!r}")
    if path.parts[1:][-len(root.parts) :] != root.parts:
        raise ValueError(f"package directory {raw} does not end with {root}")
    return path


def validate_ts_scope(path: PurePosixPath, scope: TsPackageScope) -> None:
    """Require a canonical file path inside the package's configured TypeScript coverage scope."""
    source_root = scope.root / scope.source
    if not path.is_relative_to(source_root):
        raise ValueError(f"{path} is outside {source_root}")
    if path.suffix not in scope.extensions:
        raise ValueError(f"{path} is outside TypeScript file scope for {scope.package}")
    if scope.exclude_suffixes and path.name.endswith(scope.exclude_suffixes):
        raise ValueError(f"{path} is excluded from TypeScript coverage for {scope.package}")
    rel = path.relative_to(scope.root)
    if any(rel.is_relative_to(excluded) for excluded in scope.exclude_dirs):
        raise ValueError(f"{path} is excluded from TypeScript coverage for {scope.package}")


def validate_ts_no_collisions(paths: list[PurePosixPath]) -> None:
    """Reject duplicate canonical paths and file/ancestor directory collisions."""
    seen = set(paths)
    if len(seen) != len(paths):
        raise ValueError("duplicate file path in the report")
    for path in paths:
        for ancestor in path.parents:
            if ancestor in seen:
                raise ValueError(
                    f"file path {ancestor} cannot also be an ancestor directory of {path}"
                )


def resolve_ts_paths(
    raw_paths: list[str],
    scope: TsPackageScope,
    package_root: str | None = None,
) -> list[PurePosixPath]:
    """Resolve report keys to validated repository-relative file paths for `scope`."""
    source_root = scope.root / scope.source
    explicit_dir = (
        parse_ts_package_root(package_root, scope.root) if package_root is not None else None
    )
    parsed = [(raw, *parse_ts_file_path(raw)) for raw in raw_paths]
    candidates_by_abs: list[set[PurePosixPath]] = []
    for raw, path, is_abs in parsed:
        if not is_abs:
            continue
        candidates = set(ts_package_candidates(path, scope.root, scope.source))
        if not candidates or (explicit_dir is not None and explicit_dir not in candidates):
            target = explicit_dir / scope.source if explicit_dir is not None else source_root
            raise ValueError(f"{raw} is outside {target}")
        candidates_by_abs.append(candidates)
    pkg_dir = explicit_dir
    if pkg_dir is None and candidates_by_abs:
        common = set.intersection(*candidates_by_abs)
        if not common:
            raise ValueError(f"conflicting package directories for {scope.package}")
        if len(common) > 1:
            raise ValueError(f"ambiguous package directory for {scope.package}")
        pkg_dir = next(iter(common))
    resolved = [
        scope.root / path.relative_to(pkg_dir) if is_abs and pkg_dir is not None else path
        for _, path, is_abs in parsed
    ]
    for path in resolved:
        validate_ts_scope(path, scope)
    validate_ts_no_collisions(resolved)
    return resolved


def ts_file(path: PurePosixPath, record: object) -> dict:
    """Counts of one file; vitest's summary has no per-line detail, so the missing sets are null."""
    lines_covered, lines = ts_count(record, "lines", str(path))
    branches_covered, branches = ts_count(record, "branches", str(path))
    return {
        "path": str(path),
        "lines": lines,
        "lines_covered": lines_covered,
        "branches": branches,
        "branches_covered": branches_covered,
        "uncovered_lines": None,
        "uncovered_branches": None,
    }


def ts_rows(package: str, data: dict, package_root: str | None = None) -> dict:
    """One component row from a vitest `json-summary` report (coverage-summary.json).

    Keys other than the report's own total are files; that total must equal the sum of its files.
    """
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))["typescript"]
    if package not in registry or TS_ROOT_KEY not in registry[package]:
        raise ValueError(f"unknown TypeScript package {package}")
    spec = registry[package]
    if not isinstance(data, dict) or TS_TOTAL not in data:
        raise ValueError("expected a vitest json-summary report with a total entry")
    entries = [(raw, record) for raw, record in data.items() if raw != TS_TOTAL]
    resolved = resolve_ts_paths(
        [raw for raw, _ in entries],
        TsPackageScope.from_spec(package, spec),
        package_root,
    )
    files = [ts_file(path, record) for path, (_, record) in zip(resolved, entries, strict=True)]
    result = None
    if files:
        result = {key: sum(file[key] for file in files) for key in COUNT_KEYS}
    for metric in ("lines", "branches"):
        # An empty report must still carry a consistent (zero) total.
        want = (result[f"{metric}_covered"], result[metric]) if result else (0, 0)
        if ts_count(data[TS_TOTAL], metric, TS_TOTAL) != want:
            raise ValueError(f"report total for {metric} does not match its files")
    return {
        "id": package,
        "class": spec["class"],
        "files": files,
        "totals": result,
        "mutation": None,
    }


def parse_package_map(specs: list[str], flag: str) -> dict[str, str]:
    """Parse repeatable `PACKAGE=PATH` arguments, rejecting malformed or duplicate packages."""
    mapping: dict[str, str] = {}
    for spec in specs:
        package, sep, value = spec.partition("=")
        if not sep or not package or not value:
            raise ValueError(f"expected PACKAGE=PATH for {flag}, got {spec!r}")
        if package in mapping:
            raise ValueError(f"package {package} given twice for {flag}")
        mapping[package] = value
    return mapping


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
        default="ragon-rs",
        help="Ragon Rust source root as recorded in the Rust exports (default: ragon-rs)",
    )
    table.add_argument(
        "--rust-metric",
        choices=(REGIONS, BRANCHES),
        default=REGIONS,
        help="select branches only for reports generated with cargo llvm-cov --branch",
    )
    table.add_argument(
        "--ts-json",
        action="append",
        default=[],
        metavar="PACKAGE=PATH",
        help="vitest json-summary report of a TypeScript package, e.g. ts:desktop-ui=PATH",
    )
    table.add_argument(
        "--ts-package-root",
        action="append",
        default=[],
        metavar="PACKAGE=DIR",
        help="explicit absolute package directory for a --ts-json report when paths are ambiguous",
    )
    table.add_argument(
        "--json", action="store_true", help="include per-file counts and missing lines and arcs"
    )
    args = parser.parse_args()
    if args.python_json is None and args.rust_json is None and not args.ts_json:
        parser.error("give --python-json, --rust-json or at least one --ts-json")
    rows = []
    scopes = []
    try:
        if args.python_json is not None:
            rows.extend(component_rows(json.loads(args.python_json.read_text(encoding="utf-8"))))
            scopes.append("reported Python files")
        if args.rust_json is not None:
            rows.extend(
                rust_rows(args.rust_json, recorded_path(args.rust_source_root), args.rust_metric)
            )
            scopes.append(f"reported Rust files ({args.rust_metric})")
        ts_reports = parse_package_map(args.ts_json, "--ts-json")
        ts_roots = parse_package_map(args.ts_package_root, "--ts-package-root")
        extra_roots = sorted(set(ts_roots) - set(ts_reports))
        if extra_roots:
            raise ValueError(f"--ts-package-root without --ts-json for {', '.join(extra_roots)}")
        for package, report in ts_reports.items():
            text = Path(report).read_text(encoding="utf-8")
            data = json.loads(text, object_pairs_hook=unique_object)
            rows.append(ts_rows(package, data, ts_roots.get(package)))
    except (OSError, KeyError, ValueError, TypeError, AttributeError) as error:
        parser.exit(2, f"invalid coverage input: {one_line(str(error))}\n")
    if args.json:
        scope = "reported files" if args.ts_json else " and ".join(scopes)
        json.dump({"scope": scope, "components": rows}, sys.stdout, indent=2)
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
