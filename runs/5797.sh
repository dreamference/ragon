#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Night Shift elapsed deadline checks.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case $(uname -s) in
        Darwin) export RUN_PLATFORM=mac ;;
        *) export RUN_PLATFORM=linux ;;
    esac
fi
issue=5797
export RUN_ISSUE=${RUN_ISSUE:-$issue}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || printf 'unknown')}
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
start_run "$issue" 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if [[ -n ${PYTHON:-} ]]; then
    run_python=$(command -v "$PYTHON") || exit 1
    export RUN_PYTHON=$run_python
else
    prepare_run_python
fi
run_pytest 4 \
    tests/test_night_shift.py::test_task_elapsed_timeout_survives_wall_clock_step \
    tests/test_night_shift.py::test_idle_metrics_grace_survives_wall_clock_step
finish_run
