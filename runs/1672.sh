#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 1672 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The next published release is needed for the hosted tag-to-main proof.
python3 - "$RUN_REPO/.github/workflows/docs.yml" <<'PYTHON' || exit 1
from pathlib import Path
import re
import sys

source = Path(sys.argv[1]).read_text()
jobs = dict(re.findall(r"(?m)^  ([a-z-]+):\n((?:    .*\n|\n)+)", source.split("\njobs:\n", 1)[1]))
checks = {
    "dispatch-release": ("if: github.event_name == 'release'", "actions: write",
                         'gh workflow run docs.yml --repo "${GITHUB_REPOSITORY}" --ref main'),
    "build": ("if: github.event_name != 'release'",),
    "deploy": ("needs: build",),
    "verify": ("needs: deploy",),
}
for job, required in checks.items():
    if any(line not in jobs.get(job, "") for line in required) or (
        job in ("deploy", "verify") and "always()" in jobs[job].split("steps:")[0]
    ):
        sys.exit(f"Release dispatch contract changed in {job}")
PYTHON
finish_run
