"""Report recorded line, branch, Rust region and mutation coverage by component, offline."""

import argparse
import json
import os
import posixpath
import sys
import tomllib
from dataclasses import dataclass
from datetime import datetime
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
RUN_SCHEMA: Final = "coverage-run/1"
MUTMUT: Final = "mutmut"
CARGO_MUTANTS: Final = "cargo-mutants"
MUTATION_TOOLS: Final = {"py": MUTMUT, "rust": CARGO_MUTANTS, "ts": "stryker"}
MUTMUT_EXIT_CODES: Final = "exit_code_by_key"
CARGO_BASELINE: Final = "Baseline"
CARGO_MUTANT: Final = "Mutant"
ISO_DATE_TIME_SEPARATOR: Final = "T"
STRYKER_SCHEMA_MAJORS: Final = {"1", "2"}
EQUIVALENT: Final = "equivalent"
MUTANTS: Final = "mutants"
BUDGET: Final = "budget_s"
SURVIVORS: Final = "survivors"
TABLE: Final = "table"
NORMALIZE: Final = "normalize-mutation"
MUTATION_SCOPES: Final = {"diff", "sample", "full"}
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


def unique_ts_object(pairs: list[tuple[str, object]]) -> dict:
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


def llvm_files(data: dict, source: PurePosixPath) -> dict[PurePosixPath, dict]:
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
        # `#[path = "../test_home.rs"]` is recorded as `<crate>/src/../test_home.rs`: shared test
        # code outside the measured `src/`. A path that comes back into `src/` is still refused.
        resolved = PurePosixPath(posixpath.normpath(raw.replace("\\", "/")))
        if os.pardir not in resolved.parts and not resolved.is_relative_to(source):
            filename = resolved
        else:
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
    for filename, record in llvm_files(data, source).items():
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


def ts_report_rows(args: argparse.Namespace) -> list[dict]:
    """Read one row per given TypeScript package report."""
    ts_reports = parse_package_map(args.ts_json, "--ts-json")
    ts_roots = parse_package_map(args.ts_package_root, "--ts-package-root")
    extra_roots = sorted(set(ts_roots) - set(ts_reports))
    if extra_roots:
        raise ValueError(f"--ts-package-root without --ts-json for {', '.join(extra_roots)}")
    rows = []
    for package, report in ts_reports.items():
        text = Path(report).read_text(encoding="utf-8")
        data = json.loads(text, object_pairs_hook=unique_ts_object)
        rows.append(ts_rows(package, data, ts_roots.get(package)))
    return rows


def ratio(covered: int | None, total: int | None) -> str:
    """Render the numerator and denominator, including measured empty sets."""
    if total is None or covered is None:
        return "unknown"
    if total == 0:
        return "0/0 (n/a)"
    return f"{covered}/{total} ({100 * covered / total:.1f}%)"


def read_table(args: argparse.Namespace, registry: dict) -> tuple[list[dict], list[str]]:
    """Join the given reports into registered rows and name what they cover."""
    rows: list[dict] = []
    scopes: list[str] = []
    components = registered_components(registry)
    if args.python_json is not None:
        scopes.append("reported Python files")
    if args.python_json is not None or args.mutation_json is not None:
        data = read_json(args.python_json) if args.python_json is not None else None
        rows.extend(component_rows(data, registry["python"]))
    else:
        # Without a Python or mutation report, list only the languages that were reported.
        reported = {"rust": args.rust_json is not None, "typescript": bool(args.ts_json)}
        components = registered_components(
            {k: registry[k] for k, given in reported.items() if given}
        )
    if args.rust_json is not None:
        rows.extend(
            rust_rows(args.rust_json, recorded_path(args.rust_source_root), args.rust_metric)
        )
        scopes.append(f"reported Rust files ({args.rust_metric})")
    if args.ts_json or args.ts_package_root:
        rows.extend(ts_report_rows(args))
        scopes = ["reported files"]
    register_rows(rows, components)
    if args.mutation_json is not None:
        add_mutation(rows, read_json(args.mutation_json))
        scopes.append("reported mutation components")
    return rows, scopes


def write_table(rows: list[dict], args: argparse.Namespace) -> None:
    """Print one tab-separated line per component."""
    metric_label = "Branches"
    if args.rust_json is not None and args.rust_metric == REGIONS:
        # Only Rust has regions: the Python and TypeScript rows of the same column show branches.
        languages = [
            name
            for name, given in (("Python", args.python_json), ("TypeScript", args.ts_json))
            if given
        ]
        metric_label = "Rust regions"
        if languages:
            metric_label = f"{' and '.join(languages)} branches / {metric_label}"
    sys.stdout.write(
        f"Component\tReported files\tLines (covered/total)\t{metric_label} (covered/total)"
        "\tCan-it-fail (killed/sample)\n"
    )
    for row in rows:
        counts = row["totals"] or {}
        metric = args.rust_metric if row["id"].startswith("rust:") else BRANCHES
        exclusion = row.get("exclusion")
        lines = "excluded" if exclusion else ratio(counts.get("lines_covered"), counts.get("lines"))
        secondary = (
            "excluded" if exclusion else ratio(counts.get(f"{metric}_covered"), counts.get(metric))
        )
        mutation = row["mutation"]
        score = "unknown"
        if mutation is not None:
            score = ratio(mutation["killed"] + mutation["timeout"], mutation["sample"])
        sys.stdout.write(f"{row['id']}\t{len(row['files'])}\t{lines}\t{secondary}\t{score}\n")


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
    if args.command == TABLE and not (
        args.python_json or args.rust_json or args.ts_json or args.mutation_json
    ):
        table.error("supply --python-json, --rust-json, --ts-json or --mutation-json")
    try:
        registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))
        if args.command == NORMALIZE:
            result = normalize_mutation(args, registered_components(registry))
        else:
            rows, scopes = read_table(args, registry)
            result = {"scope": " and ".join(scopes), "components": rows}
    except (OSError, KeyError, ValueError, TypeError, AttributeError) as error:
        parser.exit(2, f"invalid coverage input: {one_line(str(error))}\n")
    if args.command == NORMALIZE or args.json:
        json.dump(result, sys.stdout, indent=2)
        sys.stdout.write("\n")
        return
    write_table(rows, args)


if __name__ == "__main__":
    main()
