#!/usr/bin/env bash
# est_minutes=2 needs=none platform=spark scope=shared kit=none
# covers: Hosted arm64 release dry-run AppArmor setup and the router step, at RUN_HEAD.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4131 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
python3 - "$RUN_HEAD" "$RUN_EVIDENCE" <<'PY'
import json
import sys
from pathlib import Path
from urllib.parse import urlencode
from urllib.request import urlopen

head, evidence = sys.argv[1:]
root = "https://api.github.com/repos/dreamference/ragon/actions"
expected_steps = {"Install the code indexers and their sandbox", "Test the code index router"}

def get(route, **query):
    with urlopen(f"{root}/{route}?{urlencode(query)}", timeout=20) as reply:
        return json.load(reply)

runs = get("workflows/release-dry-run.yml/runs", branch="next/0.9.12",
           head_sha=head, status="completed", per_page=20)["workflow_runs"]
assert runs, "No completed release dry run at this head"
run = runs[0]
assert (run["head_sha"], run["head_branch"]) == (head, "next/0.9.12")
jobs = get(f"runs/{run['id']}/attempts/{run['run_attempt']}/jobs", per_page=100)["jobs"]
matches = [job for job in jobs if job["name"] in ("ragon", "build / ragon")]
assert len(matches) == 1, "Expected exactly one primary ragon job"
job = matches[0]
steps = [step for step in job["steps"] if step["name"] in expected_steps]
Path(evidence, "hosted.json").write_text(json.dumps({
    "url": run["html_url"], "head": head, "labels": job["labels"], "steps": steps,
}, indent=2) + "\n")
assert any("arm" in label.lower() for label in job["labels"]), "Expected an arm64 runner"
assert len(steps) == 2 and {step["name"] for step in steps} == expected_steps
assert all(step["conclusion"] == "success" for step in steps), "Both indexer steps must succeed"
PY
finish_run
