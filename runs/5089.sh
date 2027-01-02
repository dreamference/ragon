#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=awk
# Check the runner configuration in the supplied 0.9.13 source snapshot.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

workflow="$RUN_REPO/.github/workflows/release-dry-run.yml"
if ! awk '
    /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { job = ($1 == "codex-tests:"); step = 0 }
    /^      - / { step = job && $0 == "      - name: Codex\047s tests on the patched tree" }
    step && /^        run:/ {
        runs++
        if ($0 == "        run: ragon-admin codex test --jobs 2 --test-threads 4 --memory-max 14G")
            matches++
    }
    END { exit !(runs == 1 && matches == 1) }
' "$workflow"; then
    echo 'The hosted Codex test step must use two build jobs, four test threads and a 14G cap.' >&2
    exit 1
fi
finish_run
