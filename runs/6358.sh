#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6358 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_KIT:-} ]]; then
    require_kit
    if [[ $RUN_PLATFORM == mac ]]; then
        RAGON_CONFORM_RAGON="$RUN_KIT/bin/ragon"
    else
        RAGON_CONFORM_RAGON=$(linux_launcher)
    fi
fi
test -x "${RAGON_CONFORM_RAGON:?built launcher required}"
export RAGON_CONFORM_RAGON RAGON_REQUIRE_CONFORM=1
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python pexpect pyte
fi
run_pytest 12 tests/test_migrated_rollout_paths.py
finish_run
