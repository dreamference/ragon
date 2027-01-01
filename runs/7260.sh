#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case "$(uname -s)" in
        Darwin) RUN_PLATFORM=mac ;;
        MINGW*|MSYS*|CYGWIN*) RUN_PLATFORM=win ;;
        *) RUN_PLATFORM=linux ;;
    esac
fi
export RUN_PLATFORM
export RUN_ISSUE=${RUN_ISSUE:-7260}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$own_evidence
fi
cleanup_run() {
    if [[ -n $own_evidence ]]; then
        rm -rf -- "$own_evidence"
    fi
}
source "$RUN_REPO/runs/common.bash"
start_run 7260 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
run_pytest 2 tests/test_atomic_state_fsync.py::test_backup_schedule_syncs_timer_and_service_before_rename
finish_run
