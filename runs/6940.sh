#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: A card of an earlier pairing stays declined after the chat was paired again, five times, through the built ragon.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6940 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
# The fault is a race of the old link's end with its last answer: one good run proves little.
for _ in 1 2 3 4 5; do
  run_pytest 1 tests/test_messenger_approvals.py::test_a_telegram_card_of_an_earlier_pairing_runs_nothing || exit 1
done
finish_run
