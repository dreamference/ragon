#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: the 0.9.12 component test coverage policy is in the tree, indexed and owned, complete, and warns only in 0.9.12.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 600 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

python3 - "$RUN_REPO" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/policy.log"
import fnmatch
import re
import sys
from pathlib import Path

repo = Path(sys.argv[1])
name = "DREAMFERENCE_TEST_COVERAGE.md"
faults = []


def check(what, ok):
    print("ok  " if ok else "FAIL", what)
    if not ok:
        faults.append(what)


policy = repo / "specs" / name
check("the policy is in specs/", policy.is_file())
text = policy.read_text(encoding="utf-8") if policy.is_file() else ""

# A reader finds it through the index, and a change to it goes to a team.
index = (repo / "specs/README.md").read_text(encoding="utf-8")
rows = [line for line in index.splitlines() if line.startswith("|") and f"](./{name})" in line]
check("specs/README.md has one row that links to it", len(rows) == 1)
owners = []
for line in (repo / ".github/apps/CODEOWNERS").read_text(encoding="utf-8").splitlines():
    pattern, *teams = line.split("#")[0].split() or ["#"]
    if pattern == f"/specs/{name}" or fnmatch.fnmatch(f"/specs/{name}", pattern.rstrip("/") + "/*"):
        owners = teams
check("CODEOWNERS gives it to a team", any(team.startswith("@") for team in owners))

# What the issue asks the policy to record: scope, measurement, failure proof, ratchet and rollout.
sections = {}
for part in re.split(r"(?m)^(?=#{2,3} )", text):
    if found := re.match(r"#{2,3} (\d+(?:\.\d+)?)\.? (.+)", part):
        sections[found[1]] = part
for number, title in {
    "2": "components", "2.1": "Python", "2.2": "Rust", "2.3": "TypeScript", "3.1": "Code coverage",
    "3.2": "mutation score", "4": "Behaviour coverage", "6.1": "ratchet", "6.2": "Floors",
    "6.3": "What blocks and what warns", "6.6": "Release gates", "10": "Roll-out",
}.items():
    heading = sections.get(number, "").partition("\n")[0]
    check(f"section {number} is about {title!r}", title.lower() in heading.lower())
check("a behaviour counts only with a failure proof", "**failure proof**" in sections.get("4.1", ""))
missing = {ref for ref in re.findall(r"§(\d+(?:\.\d+)?)", re.sub(r"(?:spec )?[A-Z_]{4,} §[\d.]+", "", text)) if ref not in sections}
check(f"every section it points to exists {sorted(missing) or ''}".rstrip(), bool(text) and not missing)

# The rollout, everywhere it is stated: 0.9.12 warns, 0.9.13 is the first release that blocks.
status = next((line for line in text.splitlines() if line.startswith("**Status:**")), "")
check("the status says warn-only throughout 0.9.12", "warn-only throughout 0.9.12" in status)
gates = {line.split("**")[1] for line in sections.get("6.6", "").splitlines() if line.startswith("**0.9.")}
check("the release gates warn in 0.9.12", any(g.startswith("0.9.12") and "warn only" in g for g in gates))
check("the release gates block from 0.9.13", any(g.startswith("0.9.13") and "blocking" in g for g in gates))
phase = {m[1]: m[2] for m in re.finditer(r"(?m)^\| \*\*(\d), \w+\*\* \| ([^|]*)", sections.get("10", ""))}
check("the warn phase lasts throughout 0.9.12", "throughout 0.9.12" in phase.get("2", ""))
check("the block phase starts with 0.9.13", phase.get("3", "").startswith("from 0.9.13"))
early = re.findall(r"[^.|\n]*\bblocked from 0\.9\.12\b[^.|\n]*", text)
check("no sentence blocks a change in 0.9.12", bool(text) and not early)
sys.exit(bool(faults))
PY
finish_run
