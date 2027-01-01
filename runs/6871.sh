#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: A messenger on a secondary node is refused there and answered on the primary, through the built ragon and ragon-signal.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6871 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 3 tests/test_messenger_secondary.py -k "not left_on" || exit 1
finish_run
