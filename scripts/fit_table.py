"""The release table of the fit check: its checker and its builder.

specs/DREAMFERENCE_FIT_CARD.md §4, §5.1 and §8. `release/fit-table.json` holds the tiers rule, the chip
families and the measured or estimated rows; `release/fit-measurements/*.md` are the sanitized measurement
files every measured cell names.

    fit_table.py check [--root DIR]                  schema, sources, bases, rules, no host names
    fit_table.py build --release X.Y.Z [--root DIR]  fills release and disk_needed_gb, writes the JSON
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
from pathlib import Path
from typing import Any, Final

REPO_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
TABLE_PATH: Final[str] = "release/fit-table.json"
MEASUREMENTS_DIR: Final[str] = "release/fit-measurements"

NOMINAL_SIZES_GB: Final[list[int]] = [16, 24, 32, 36, 48, 64, 96, 128, 192, 256]
BELOW_FRACTION: Final[float] = 0.85
TIERS: Final[list[dict[str, Any]]] = [
    {"min_gb": 128, "tier": "full"},
    {"min_gb": 64, "tier": "entry"},
    {"min_gb": 0, "tier": "client"},
]
CELLS: Final[tuple[str, ...]] = ("read_tps", "write_tps", "first_token_2k_s", "conversations")
ROW_KEYS: Final[frozenset[str]] = frozenset(
    {"family", "memory_gb", "os", "tier", "compare", "reason", "source", *CELLS}
)
ESTIMATE_RULES: Final[frozenset[str]] = frozenset({"same_chip_less_memory", "server_plan"})
OS_VALUES: Final[frozenset[str]] = frozenset({"linux", "macos", "windows", "any"})

# Ragon 0.9.12 supports 64 GB Strix Halo on Linux as a client (tracker #5248).
CLIENT_ONLY_ROWS: Final[frozenset[tuple[str, str, int]]] = frozenset({("amd-gfx1151", "linux", 64)})

# Fixed part of the disk figure: the largest target checkpoint measured on a test machine (21.9 GB on
# Windows, rounded up) and room for the engine, its image, caches and the user's work.
TARGET_MODEL_GB: Final[float] = 22.0
HEADROOM_GB: Final[float] = 20.0

# Sizes of the release-hosted assets (RELEASE_HOSTED_MODELS), by the file name at the end of the url.
# `build` refuses an asset that is not listed, so a new hosted file cannot leave the disk figure short.
HOSTED_ASSET_BYTES: Final[dict[str, int]] = {
    "qwen3.8-27b-dflash2-nvfp4-scalesearch.safetensors": 1550153248,
    "qwen3.8-27b-dflash2-nvfp4-scalesearch.config.json": 2617,
    "qwen3.8-27b-dflash2-nvfp4-scalesearch.hf_quant_config.json": 773,
    "qwen3.8-27b-sparse-head.safetensors": 129892680,
}

# What a measurement file must never carry: host names, user names, addresses, home paths.
HOST_PATTERN: Final[re.Pattern[str]] = re.compile(
    r"puffin|win2-box|\bstudio-?\d|\bmini-?\d|\b(?:first|second|third|fourth|fifth|sixth|seventh)-puffin\b"
    r"|\b\d{1,3}(?:\.\d{1,3}){3}\b|/home/|/Users/|C:\\Users|\b[\w.+-]+@[\w-]+\.[\w.-]+\b|~/",
    re.IGNORECASE,
)
RELEASE_PATTERN: Final[re.Pattern[str]] = re.compile(r"^\d+\.\d+\.\d+$")


def load_table(root: Path) -> dict[str, Any]:
    """Reads the release table under `root`.

    Args:
        root (Path): Repository root (or a copy of its `release/` folder's parent).

    Returns:
        dict[str, Any]: The parsed table.
    """
    return json.loads((root / TABLE_PATH).read_text(encoding="utf-8"))


def tier_for(memory_gb: int, tiers: list[dict[str, Any]]) -> str:
    """Returns the tier of a nominal memory size under a tiers rule.

    Args:
        memory_gb (int): Nominal memory in GB.
        tiers (list[dict[str, Any]]): The rule's tiers, largest `min_gb` first.

    Returns:
        str: The tier name.
    """
    for step in sorted(tiers, key=lambda t: -t["min_gb"]):
        if memory_gb >= step["min_gb"]:
            return str(step["tier"])
    return "client"


def _measurement_exists(root: Path, ref: Any) -> bool:
    """Tells whether `ref` names a committed measurement file under `release/fit-measurements/`."""
    if not isinstance(ref, str) or not ref.startswith(MEASUREMENTS_DIR + "/") or ".." in ref:
        return False
    return (root / ref).is_file()


def _check_rules(rules: Any) -> list[str]:
    """Checks the `rules` block against the tier rule of spec §3."""
    if not isinstance(rules, dict):
        return ["rules: missing"]
    errors = []
    if rules.get("nominal_sizes_gb") != NOMINAL_SIZES_GB:
        errors.append("rules.nominal_sizes_gb differs from spec §3.3")
    if rules.get("below_fraction") != BELOW_FRACTION:
        errors.append("rules.below_fraction differs from spec §3.3")
    if rules.get("tiers") != TIERS:
        errors.append("rules.tiers differs from spec §3.1 (128 full, 64 entry, below client)")
    disk = rules.get("disk_needed_gb")
    if isinstance(disk, bool) or not isinstance(disk, int) or disk < 0:
        errors.append("rules.disk_needed_gb must be a non-negative integer")
    return errors


def _check_families(families: Any) -> tuple[list[str], dict[str, dict[str, Any]]]:
    """Checks the families list; returns the errors and the families by id."""
    errors: list[str] = []
    by_id: dict[str, dict[str, Any]] = {}
    if not isinstance(families, list) or not families:
        return ["families: missing or empty"], by_id
    for fam in families:
        fid = fam.get("id") if isinstance(fam, dict) else None
        if not isinstance(fid, str) or fid in by_id:
            errors.append(f"families: bad or duplicate id {fid!r}")
            continue
        by_id[fid] = fam
        if not isinstance(fam.get("match"), dict) or not isinstance(fam.get("engine"), bool):
            errors.append(f"family {fid}: needs match (object) and engine (bool)")
        elif not fam["engine"] and not fam.get("reason"):
            errors.append(f"family {fid}: engine false needs a reason")
    return errors, by_id


def _check_cell(root: Path, label: str, cell: Any) -> list[str]:
    """Checks one measured or estimated cell of a row."""
    if not isinstance(cell, dict):
        return [f"{label}: not an object (an unknown cell is absent)"]
    value = cell.get("value")
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return [f"{label}: value must be a number"]
    kind = cell.get("kind")
    if kind == "M":
        if not _measurement_exists(root, cell.get("source")):
            return [
                f"{label}: M cell source {cell.get('source')!r} is not a file in {MEASUREMENTS_DIR}/"
            ]
    elif kind == "E":
        errors = []
        if cell.get("from") not in ESTIMATE_RULES:
            errors.append(
                f"{label}: E cell rule {cell.get('from')!r} is not one of {sorted(ESTIMATE_RULES)}"
            )
        if not _measurement_exists(root, cell.get("base")):
            errors.append(f"{label}: E cell has no measured base file ({cell.get('base')!r})")
        return errors
    else:
        return [f"{label}: kind must be M or E, got {kind!r}"]
    return []


def _expected_tier(fam: dict[str, Any], memory_gb: int, os_name: str) -> str:
    """The tier a row must carry: a family's `warn_memory_gb` is a node with a little-room warning."""
    if not fam.get("engine"):
        return "client"
    if (fam["id"], os_name, memory_gb) in CLIENT_ONLY_ROWS:
        return "client"
    return "entry" if memory_gb == fam.get("warn_memory_gb") else tier_for(memory_gb, TIERS)


def _check_row(root: Path, index: int, row: Any, families: dict[str, dict[str, Any]]) -> list[str]:
    """Checks one row of the table."""
    if not isinstance(row, dict):
        return [f"rows[{index}]: not an object"]
    fam = families.get(row.get("family")) if isinstance(row.get("family"), str) else None
    label = f"rows[{index}] ({row.get('family')}, {row.get('memory_gb')} GB, {row.get('os')})"
    errors = [f"{label}: unknown key {key!r}" for key in sorted(set(row) - ROW_KEYS)]
    if fam is None:
        errors.append(f"{label}: unknown family")
    if row.get("memory_gb") not in NOMINAL_SIZES_GB:
        errors.append(f"{label}: memory_gb is not a nominal size")
    os_name = row.get("os")
    if not isinstance(os_name, str) or os_name not in OS_VALUES:
        errors.append(f"{label}: os must be one of {sorted(OS_VALUES)}")
    if fam is not None and row.get("memory_gb") in NOMINAL_SIZES_GB:
        expected = _expected_tier(fam, row["memory_gb"], row.get("os"))
        if row.get("tier") != expected:
            errors.append(
                f"{label}: tier {row.get('tier')!r} disagrees with the rule ({expected!r})"
            )
    for name in CELLS:
        if name in row:
            errors += _check_cell(root, f"{label} {name}", row[name])
    if "source" in row and not _measurement_exists(root, row["source"]):
        errors.append(f"{label}: source {row['source']!r} is not a file in {MEASUREMENTS_DIR}/")
    compare = row.get("compare")
    if compare is not None and (
        not isinstance(compare, dict)
        or not all(compare.get(k) for k in ("key", "date"))
        or not _measurement_exists(root, compare.get("source"))
    ):
        errors.append(f"{label}: compare needs a key, a date and a source measurement file")
    if row.get("tier") == "client" and any(name in row for name in CELLS):
        errors.append(f"{label}: a client row carries no speed cells")
    return errors


def _check_duplicates_and_bases(rows: list[Any]) -> list[str]:
    """Rows are unique by (family, memory, os); an E cell's base is the source of a measured cell."""
    dict_rows = [row for row in rows if isinstance(row, dict)]
    seen: set[tuple[Any, ...]] = set()
    errors = []
    for row in dict_rows:
        key = (repr(row.get("family")), repr(row.get("memory_gb")), repr(row.get("os")))
        if key in seen:
            errors.append(f"duplicate row {key}")
        seen.add(key)
    measured = {
        (repr(row.get("family")), row[name].get("source"))
        for row in dict_rows
        for name in CELLS
        if isinstance(row.get(name), dict) and row[name].get("kind") == "M"
    }
    for row in dict_rows:
        for name in CELLS:
            cell = row.get(name)
            if (
                isinstance(cell, dict)
                and cell.get("kind") == "E"
                and (repr(row.get("family")), cell.get("base")) not in measured
            ):
                errors.append(
                    f"{row.get('family')} {name}: base {cell.get('base')!r} is not the source of a measured cell of the same family"
                )
    return errors


def _check_host_names(root: Path) -> list[str]:
    """Scans the measurement files and the table for host names, addresses and home paths."""
    errors = []
    paths = sorted((root / MEASUREMENTS_DIR).glob("*.md")) + [root / TABLE_PATH]
    for path in paths:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            hit = HOST_PATTERN.search(line)
            if hit:
                errors.append(
                    f"{path.relative_to(root)}:{number}: host-like token {hit.group(0)!r}"
                )
    return errors


def check_table(root: Path) -> list[str]:
    """Checks the table and its measurement files.

    Args:
        root (Path): Repository root.

    Returns:
        list[str]: One message per problem; empty when the table is sound.
    """
    try:
        table = load_table(root)
    except (OSError, ValueError) as exc:
        return [f"{TABLE_PATH}: cannot read ({exc})"]
    if not isinstance(table, dict):
        return [f"{TABLE_PATH}: not an object"]
    errors: list[str] = []
    if table.get("schema") != 1:
        errors.append("schema must be 1")
    if not isinstance(table.get("release"), str) or not RELEASE_PATTERN.match(table["release"]):
        errors.append("release must look like X.Y.Z")
    errors += _check_rules(table.get("rules"))
    family_errors, families = _check_families(table.get("families"))
    errors += family_errors
    rows = table.get("rows")
    if not isinstance(rows, list) or not rows:
        errors.append("rows: missing or empty")
    else:
        for index, row in enumerate(rows):
            errors += _check_row(root, index, row, families)
        errors += _check_duplicates_and_bases(rows)
    return errors + _check_host_names(root)


def disk_needed_gb() -> int:
    """Computes the disk figure: hosted assets, the target model and the fixed headroom.

    Returns:
        int: Whole GB, rounded up.

    Raises:
        SystemExit: A release-hosted file has no size in `HOSTED_ASSET_BYTES`.
    """
    sys.path.insert(0, str(REPO_ROOT))
    from dreamference.hardware.model_matrix_registry import RELEASE_HOSTED_MODELS

    total = 0
    for source in RELEASE_HOSTED_MODELS.values():
        for entry in source["files"].values():
            name = entry["url"].rsplit("/", 1)[-1]
            if name not in HOSTED_ASSET_BYTES:
                raise SystemExit(
                    f"fit_table: no size for the hosted asset {name}; add it to HOSTED_ASSET_BYTES"
                )
            total += HOSTED_ASSET_BYTES[name]
    return math.ceil(total / 1e9 + TARGET_MODEL_GB + HEADROOM_GB)


def build_table(root: Path, release: str) -> dict[str, Any]:
    """Fills `release` and `disk_needed_gb` and writes the table.

    Args:
        root (Path): Repository root.
        release (str): The release, X.Y.Z.

    Returns:
        dict[str, Any]: The table as written.
    """
    if not RELEASE_PATTERN.match(release):
        raise SystemExit("fit_table: --release must look like X.Y.Z")
    table = load_table(root)
    table["release"] = release
    table["rules"]["disk_needed_gb"] = disk_needed_gb()
    (root / TABLE_PATH).write_text(json.dumps(table, indent=2) + "\n", encoding="utf-8")
    return table


def main(argv: list[str] | None = None) -> int:
    """Runs `check` or `build`.

    Args:
        argv (list[str] | None): Arguments; the process's own when None.

    Returns:
        int: 0 on success, 1 when `check` finds problems.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("check", "build"):
        cmd = sub.add_parser(name)
        cmd.add_argument("--root", type=Path, default=REPO_ROOT)
        if name == "build":
            cmd.add_argument("--release", required=True)
    args = parser.parse_args(argv)
    if args.command == "build":
        table = build_table(args.root, args.release)
        print(
            f"fit-table: release {table['release']}, disk_needed_gb {table['rules']['disk_needed_gb']}"
        )
        return 0
    errors = check_table(args.root)
    for message in errors:
        print(f"❌ {message}")
    if not errors:
        print("✅ fit-table: sound")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
