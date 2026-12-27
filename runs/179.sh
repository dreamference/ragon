#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none hosted=true
# The released GB10 fixture covers the engine contract. The native launcher and
# writer matrix belongs to #5011.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 179 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# The checkout keeps one record, of the engine it pins; a new pin replaces it.
records=("$RUN_REPO"/.github/engine-hand-runs/*/)
pin=$(basename "${records[0]}")
receipt_dir=".github/engine-hand-runs/$pin"
if ! command -v python3 >/dev/null || [[ ${#records[@]} != 1 || ! $pin =~ ^[0-9a-f]{40}$ ]] ||
    ! test -r "$RUN_REPO/$receipt_dir/pytest.json"; then
    rm -rf -- "$fixture" || exit 1
    trap - EXIT
    printf '%s\n' 'Hosted evidence pending: Python 3 or the one pinned GB10 receipt is unavailable'
    exit 75
fi
python3 - "$RUN_REPO/$receipt_dir/pytest.json" <<'PY' || exit 1
from collections import Counter
import json
from pathlib import Path
import sys

reports = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
runs = [run for run in reports if run["test"] == "tiny_request_span"]
if len(runs) != 1 or runs[0]["exit"] != 0:
    sys.exit("Expected one successful tiny_request_span pytest process")
cases = Counter()
for name, phase, outcome in runs[0]["reports"]:
    if not name.startswith("tests/server/tiny_request_span.py::") or outcome != "passed":
        sys.exit(f"Non-passing or unexpected request-span report: {name} {phase} {outcome}")
    cases[name, phase] += 1
names = {name for name, _ in cases}
expected = Counter((name, phase) for name in names for phase in ("setup", "call", "teardown"))
# The hosted gate below compares the names with the pinned engine's own cases.
if len(names) < 17 or cases != expected:
    sys.exit("Expected at least 17 request-span cases with one passing report per phase")
print(f"Pinned tiny_request_span: all {len(names)} cases passed")
PY
cp "$RUN_REPO/$receipt_dir/pytest.json" "$RUN_EVIDENCE/pinned-pytest.json" || exit 1
check_ci engine-chat.yml b1d004bfa5bf26e63f69ccf0592d1db359497e51 \
    "Recorded GB10 run of the pinned server|~Check the hand run against this commit's pin" \
    --source \
    ".github/workflows/engine-chat.yml#gpu-hand-run#Check the hand run against this commit's pin|python3 scripts/engine_hand_run.py check" \
    "$receipt_dir/record.json|\"tiny_request_span\"" || exit 1
finish_run
