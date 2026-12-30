#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: An answer cut at its output limit is never taken as finished by the built ragon, whichever last event the engine sends: one nudge with the loop guard, an error after that one request without it.
set -euo pipefail
receipt='RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# shellcheck source=runs/common.bash
if [[ -z ${RUN_REPO:-} ]] || ! source "$RUN_REPO/runs/common.bash"; then
    printf "$receipt\n" 6378 FAIL "${RUN_PLATFORM:-$(uname -s)}" "${RUN_HEAD:-unknown}"
    exit 1
fi
start_run 6378 "$receipt" || exit 1
require_kit || exit 1
RAGON_BIN=$(linux_launcher) || exit 1
export RAGON_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 4 tests/test_loop_guard_binary.py -k length_cut || exit 1
finish_run
