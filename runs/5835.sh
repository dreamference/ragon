#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-5835}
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
start_run 5835 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_adapter_train_command.py::test_remote_trainer_confirmation_eof_refuses_cleanly
finish_run
