#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-7275}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    if [[ $(uname -s) == Darwin ]]; then RUN_PLATFORM=mac; else RUN_PLATFORM=linux; fi
fi
export RUN_PLATFORM

own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$own_evidence
fi
cleanup_run() {
    if [[ -n $own_evidence ]]; then rm -rf -- "$own_evidence"; fi
}
source "$RUN_REPO/runs/common.bash"
start_run 7275 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then prepare_run_python; fi
# The comparison's tests serve both sides on this machine and ask nothing outside it.
run_pytest 24 tests/test_standin_compare.py
finish_run
