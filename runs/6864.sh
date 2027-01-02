#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: A question without an answer is told in the chat once and its reason stands in the bridge's log, through the built ragon.
# covers: The Telegram harness reports the failing question's first reply by topic without its text.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6864 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 14 tests/test_messenger_failures.py \
    tests/test_messenger_live.py::test_failure_diagnostic_is_correlated_and_body_free || exit 1
finish_run
