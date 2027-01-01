#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: The four facts about the built agent server that the bridges' self-test rests on (piece 0).
# It is FAIL for as long as one of them is false: a case that is marked as a known failure counts as one.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6846 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing program fails here instead of being skipped.
export RAGON_BIN RAGON_RELEASE_GATE=1
prepare_run_python pytest-xdist || exit 1
cd "$RUN_REPO"
run_pytest 4 -n 4 --runxfail tests/test_self_test_gate.py || exit 1
finish_run
