#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5961 RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5961 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RAGON_CONFORM_RAGON:-} ]]; then
    require_kit
    RAGON_CONFORM_RAGON=$(linux_launcher)
fi
export RAGON_CONFORM_RAGON RAGON_REQUIRE_CONFORM=1 RAGON_CONFORM_HERMETIC_PRIMARY=1
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python pexpect pyte
fi
run_pytest 1 tests/test_daemon_update.py::test_the_invoking_install_is_updated_when_another_is_first_on_path
finish_run
