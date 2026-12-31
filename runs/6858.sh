#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: Paired Matrix and Telegram chats get the model's answer on a node with accounts, through the built ragon.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6858 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 5 tests/test_messenger_bound_round_trip.py || exit 1
finish_run
