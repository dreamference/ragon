#!/usr/bin/env python3
"""Check JavaScript dependency counts or update their recorded ceilings.

To raise a ceiling, an owner decision must first be recorded in
.github/dependency-count-approvals.json on the protected release branch.
The file is a list of records with reference, path, old_count, new_count,
date (ISO 8601), reason, and authority ("owner"). A working-tree copy is never an approval.
"""

import argparse
import json
import os
import subprocess
import sys
from datetime import date
from pathlib import Path
from typing import Final

BASELINE: Final = Path("tests/dependency_counts_baseline.json")
NPM_LOCK: Final = "package-lock.json"
OWNER: Final = "owner"
APPROVALS: Final = ".github/dependency-count-approvals.json"
UPSTREAM_REFS: Final = ("refs/remotes/origin/next/0.9.13", "refs/remotes/origin/main")


def git_text(*args: str) -> str:
    """Read Git metadata without printing Git's own errors."""
    return subprocess.check_output(["git", *args], text=True, stderr=subprocess.DEVNULL)


def committed_json(ref: str, path: str):
    """Read a JSON file from a trusted upstream ref if present."""
    try:
        return json.loads(git_text("show", f"{ref}:{path}"))
    except subprocess.CalledProcessError:
        return None


def valid_metadata(record: dict) -> bool:
    """Require the date and reason alongside the exact authorization."""
    try:
        date.fromisoformat(record["date"])
        return bool(record["reason"].strip())
    except (AttributeError, KeyError, TypeError, ValueError):
        return False


def approved_raise(
    ledger: list[dict], reference: str, path: str, old: int, new: int
) -> dict | None:
    """Resolve an exact approval from the protected upstream decision ledger."""
    for record in ledger:
        if (
            record.get("reference") == reference
            and record.get("authority") == OWNER
            and record.get("path") == path
            and record.get("old_count") == old
            and record.get("new_count") == new
            and valid_metadata(record)
        ):
            return record
    return None


def packages_at_head(path: str) -> set[str]:
    """Get previous package keys when updating a modified lockfile."""
    preceding = committed_json("HEAD", path) or {}
    return set(preceding.get("packages", {})) - {""}


def lock_paths():
    if Path(".git").exists():
        yield from (
            path
            for path in git_text("ls-files", "-z").split("\0")
            if Path(path).name == NPM_LOCK and not path.startswith("codex/")
        )
        return
    for directory, subdirs, files in os.walk("."):
        subdirs[:] = [
            name
            for name in subdirs
            if name != "node_modules" and not (directory == "." and name == "codex")
        ]
        if NPM_LOCK in files:
            yield (Path(directory) / NPM_LOCK).as_posix()


def javascript_locks() -> dict[str, set[str]]:
    """Read the package keys counted by the JavaScript ratchet."""
    return {
        path: set(json.loads(Path(path).read_text(encoding="utf-8"))["packages"]) - {""}
        for path in lock_paths()
    }


def check_counts(baseline: dict, args: argparse.Namespace, ledger: list[dict]) -> list[str]:
    """Validate registration and counts before writing any baseline updates."""
    ceilings = baseline["javascript"]
    locks = javascript_locks()
    errors = [f"unregistered lockfile: {path}" for path in sorted(locks.keys() - ceilings.keys())]
    errors.extend(
        f"missing tracked lockfile: {path}" for path in sorted(ceilings.keys() - locks.keys())
    )
    for path in sorted(locks.keys() & ceilings.keys()):
        old, new = ceilings[path], len(locks[path])
        if new > old:
            approval = (
                approved_raise(ledger, args.approval, path, old, new) if args.allow_raise else None
            )
            if approval is None:
                packages = ", ".join(sorted(locks[path] - packages_at_head(path)))
                detail = f"\nAdded packages: {packages}" if packages else ""
                errors.append(f"{path}: {old} -> {new} (+{new - old}){detail}")
                continue
            baseline.setdefault("approvals", []).append(approval)
        ceilings[path] = new
    return errors


def upstream_baseline(base_ref: str | None) -> tuple[str | None, dict]:
    """Find the initial or latest checked-in ceilings on an available target ref."""
    for ref in (base_ref,) if base_ref else UPSTREAM_REFS:
        baseline = committed_json(ref, BASELINE.as_posix())
        if baseline is not None:
            return ref, baseline
    return None, {}


def check_ceiling_raises(baseline: dict, upstream: dict, ledger: list[dict]) -> list[str]:
    """Validate all owner records and replay new raises in their recorded order."""
    ceilings = dict(upstream.get("javascript", {}))
    historical = upstream.get("approvals", [])
    seen = set()
    errors = []
    for record in baseline.get("approvals", []):
        if not isinstance(record, dict):
            errors.append("invalid dependency-count approval record")
            continue
        reference = record.get("reference")
        path = record.get("path")
        old, new = record.get("old_count"), record.get("new_count")
        if (
            not isinstance(reference, str)
            or not reference.strip()
            or not isinstance(path, str)
            or type(old) is not int
            or type(new) is not int
            or not 0 <= old < new
            or record != approved_raise(ledger, reference, path, old, new)
        ):
            errors.append(
                f"{path}: approval {reference} must match an upstream owner decision exactly"
            )
            continue
        key = (reference, path, old, new)
        if key in seen:
            errors.append(f"{path}: duplicate approval {reference}")
            continue
        seen.add(key)
        if record in historical:
            continue
        expected = ceilings.get(path)
        if old != expected:
            errors.append(f"{path}: approval {reference} starts at {old}, expected {expected}")
            continue
        ceilings[path] = new

    for path, new in baseline["javascript"].items():
        old = ceilings.get(path, new)
        if new <= old:
            continue
        errors.append(
            f"{path}: ceiling {old} -> {new} (+{new - old}) requires an upstream owner decision"
        )
    return errors


def main() -> int:
    """Run the ratchet and write a successful update only when requested."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, default=BASELINE)
    parser.add_argument(
        "--base-ref", help="trusted upstream commit containing the baseline and owner ledger"
    )
    parser.add_argument("--update-baseline", action="store_true")
    parser.add_argument("--allow-raise", action="store_true")
    parser.add_argument("--approval")
    args = parser.parse_args()
    if args.allow_raise != bool(args.approval) or (args.allow_raise and not args.update_baseline):
        parser.error("--allow-raise and --approval must be used together with --update-baseline")
    baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
    ref, upstream = upstream_baseline(args.base_ref) if Path(".git").exists() else (None, {})
    if ref is None and (args.base_ref or args.allow_raise or baseline.get("approvals")):
        sys.stderr.write(
            "No upstream dependency baseline; give --base-ref with a trusted upstream commit.\n"
        )
        return 1
    ledger = (committed_json(ref, APPROVALS) or []) if ref else []
    if not isinstance(ledger, list) or not all(isinstance(record, dict) for record in ledger):
        sys.stderr.write("Invalid upstream dependency-count approval ledger.\n")
        return 1
    errors = check_ceiling_raises(baseline, upstream, ledger)
    if not errors:
        errors = check_counts(baseline, args, ledger)
        if not errors and args.update_baseline:
            errors = check_ceiling_raises(baseline, upstream, ledger)
    if errors:
        sys.stderr.write("\n".join(errors) + "\n")
        return 1
    if args.update_baseline:
        temporary = args.baseline.with_suffix(".tmp")
        temporary.write_text(
            json.dumps(baseline, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        temporary.replace(args.baseline)
    return 0


if __name__ == "__main__":
    sys.exit(main())
