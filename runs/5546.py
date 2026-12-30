"""Inventory test candidates in the pinned Codex tree and the Ragon skip list."""

import csv
from pathlib import Path
import re
import subprocess
import sys
import tomllib


RETEST = {
    "cli-name": "test overlay",
    "tui-feedback": "snapshot overlay or removed feedback feature",
    "tui-remote-catalog-hints": "test overlay",
    "tui-apps-manage-label": "test overlay",
    "app-server-analytics-timeouts": "functional test overlay; analytics-only cases stay skipped",
    "tui-usage": "upstream feature replaced",
    "tui-pets": "upstream feature removed",
    "cli-update": "test against the release fixture",
    "analytics": "functional test overlay; analytics-only cases stay skipped",
    "network-channels": "loopback test overlay or deliberately removed channel",
    "log-store-text": "test overlay for the retained log fields",
    "sandbox-read-only-network": "test overlay for the air-gap setting",
    "env-tls": "clean build and isolated transport variables",
    "env-exec-server": "clean upstream remote-environment fixture",
    "env-tmp-markers": "clean temporary root and isolated execution order",
    "env-v8": "prebuilt test target with the matching V8 feature",
}


def git(repo: Path, *args: str) -> str:
    """Read the pinned tree without creating a checkout."""
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True)


def inventory(repo: Path, pin: str, skips: Path, evidence: Path) -> None:
    """Save skip reasons, runnable environment selectors and test inventory signals."""
    text = skips.read_text(encoding="utf-8")
    config = tomllib.loads(text)
    groups = dict(re.findall(r"^# ([\w-]+): (\d+) tests?\n\[\[test\]\]", text, re.MULTILINE))
    entries = config.get("test", [])
    if len(groups) != len(entries):
        sys.exit("Each test skip entry needs a unique named group")

    expressions = []
    cases = []
    with (evidence / "skip-inventory.tsv").open("w", encoding="utf-8", newline="") as output:
        table = csv.writer(output, delimiter="\t")
        table.writerow(("kind", "group", "declared_count", "reason", "retest"))
        for kind, field in (("package", "name"), ("target", "package")):
            for entry in config.get(kind, []):
                name = entry[field] if kind == "package" else f"{entry[field]}::{entry['test']}"
                retest = "unshipped feature" if kind == "package" else "test-side compile fix"
                table.writerow((kind, name, "", entry["reason"], retest))
        for group, entry in zip(groups, entries, strict=True):
            table.writerow(("test", group, groups[group], entry["reason"],
                            RETEST.get(group, "review needed")))
            if group.startswith("env-"):
                expression = " ".join(entry["filter"].split())
                selectors = re.findall(r"\(binary_id\(([^()]+)\) & test\(=([^()]+)\)\)", expression)
                if expression != " | ".join(f"(binary_id({target}) & test(={case}))" for target, case in selectors):
                    sys.exit(f"Unrecognized environment test selector in {group}")
                expressions.append(f"({expression})")
                cases.extend(f"{target} {case}" for target, case in selectors)
    (evidence / "env-filter.txt").write_text(" | ".join(expressions), encoding="utf-8")
    (evidence / "env-cases.txt").write_text("".join(f"{case}\n" for case in cases), encoding="utf-8")

    paths = git(repo, "ls-tree", "-r", "--name-only", pin).splitlines()
    markers = r"^\s*#\[(ignore|cfg\(feature)|^\s*\[\[bench\]\]|^required-features\s*=|^\s*//!?/[ ]*```(rust|no_run)?\s*$"
    result = subprocess.run(
        ["git", "-C", str(repo), "grep", "-nE", markers, pin, "--", "codex-rs"],
        capture_output=True, text=True, check=False,
    )
    if result.returncode not in (0, 1):
        sys.exit("Could not inspect Rust test markers at the pin")
    (evidence / "rust-markers.txt").write_text(result.stdout, encoding="utf-8")
    with (evidence / "codex-inventory.tsv").open("w", encoding="utf-8") as output:
        output.write(f"pin\t{pin}\n")
        for path in paths:
            if path.startswith(("sdk/", "scripts/", "tools/", ".github/workflows/")) or (
                path.startswith("codex-rs/") and any(part in path for part in ("/tests/", "/benches/"))
            ):
                output.write(f"candidate\t{path}\n")
    print(f"Inventoried {len(groups)} skip groups and {len(cases)} environment selectors")


if __name__ == "__main__":
    repository, commit, config_path, output_path = sys.argv[1:]
    inventory(Path(repository), commit, Path(config_path), Path(output_path))
