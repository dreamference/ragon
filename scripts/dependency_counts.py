#!/usr/bin/env python3
"""Check JavaScript dependency counts or update their recorded ceilings.

To raise a ceiling, an owner decision must first be recorded in
.github/dependency-count-approvals.json on the protected release branch.
The file is a list of records with reference, path, old_count, new_count,
date (ISO 8601), reason, and authority ("owner"). A working-tree copy is never an approval.
"""

import argparse
import json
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


def approved_raise(reference: str, path: str, old: int, new: int) -> dict | None:
    """Resolve an exact approval from the protected upstream decision ledger."""
    for ref in UPSTREAM_REFS:
        for record in committed_json(ref, APPROVALS) or []:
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


def javascript_locks() -> dict[str, set[str]]:
    """Read the package keys counted by the JavaScript ratchet."""
    return {
        path: set(json.loads(Path(path).read_text(encoding="utf-8"))["packages"]) - {""}
        for path in git_text("ls-files", "-z").split("\0")
        if Path(path).name == NPM_LOCK and not path.startswith("codex/")
    }


def check_counts(baseline: dict, args: argparse.Namespace) -> list[str]:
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
            approval = approved_raise(args.approval, path, old, new) if args.allow_raise else None
            if approval is None:
                packages = ", ".join(sorted(locks[path] - packages_at_head(path)))
                detail = f"\nAdded packages: {packages}" if packages else ""
                errors.append(f"{path}: {old} -> {new} (+{new - old}){detail}")
                continue
            baseline.setdefault("approvals", []).append(approval)
        ceilings[path] = new
    return errors


def upstream_baseline() -> dict:
    """Find the initial or latest checked-in ceilings on an available target ref."""
    for ref in UPSTREAM_REFS:
        baseline = committed_json(ref, BASELINE.as_posix())
        if baseline is not None:
            return baseline
    return {}


def check_ceiling_raises(baseline: dict) -> list[str]:
    """Reject hand-edited ceiling raises unless upstream has the exact approval."""
    upstream = upstream_baseline().get("javascript", {})
    errors = []
    for path, new in baseline["javascript"].items():
        old = upstream.get(path, new)
        if new <= old:
            continue
        if not any(
            record == approved_raise(record.get("reference", ""), path, old, new)
            for record in baseline.get("approvals", [])
        ):
            errors.append(
                f"{path}: ceiling {old} -> {new} (+{new - old}) requires an upstream owner decision"
            )
    return errors


def main() -> int:
    """Run the ratchet and write a successful update only when requested."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, default=BASELINE)
    parser.add_argument("--update-baseline", action="store_true")
    parser.add_argument("--allow-raise", action="store_true")
    parser.add_argument("--approval")
    args = parser.parse_args()
    if args.allow_raise != bool(args.approval) or (args.allow_raise and not args.update_baseline):
        parser.error("--allow-raise and --approval must be used together with --update-baseline")
    baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
    errors = check_ceiling_raises(baseline)
    errors.extend(check_counts(baseline, args))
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
