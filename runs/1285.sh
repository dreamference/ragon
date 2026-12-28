#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: The built bridge on a real homeserver with separate accounts: who can read a room, for all six points of the issue.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 1285 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
export RAGON_MESSENGER_BIN
prepare_run_python matrix-synapse==1.167.1 || exit 1
python3 "$RUN_REPO/runs/1285.py" "$fixture" "$RUN_EVIDENCE" 2>&1 | tee "$RUN_EVIDENCE/checks.log" || exit 1
finish_run
