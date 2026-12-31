#!/usr/bin/env bash
# Run script: the line a model server's start prints holds the engine's key back (#6771).
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-6771}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}
own_evidence=0
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    own_evidence=1
fi
cleanup_run() {
    [[ $own_evidence == 1 ]] && rm -rf -- "$RUN_EVIDENCE" || true
}
if [[ -z ${RUN_PYTHON:-} ]]; then
    if [[ -n ${PYTHON:-} ]]; then
        export RUN_PYTHON=$PYTHON
    elif [[ -x "$RUN_REPO/.venv/bin/python" ]]; then
        export RUN_PYTHON="$RUN_REPO/.venv/bin/python"
    fi
fi
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6771 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest' >/dev/null 2>&1; then
    prepare_run_python || exit 1
fi
run_pytest 2 --runxfail \
    tests/test_vllm_server_review.py::test_the_start_line_holds_back_the_engines_key
finish_run
