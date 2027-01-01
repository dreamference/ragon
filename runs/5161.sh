#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5161 RUN_PLATFORM=${RUN_PLATFORM:-linux}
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
start_run 5161 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' 2>/dev/null; then
    prepare_run_python
fi
run_pytest 1 tests/test_advisor_serve_only.py::test_a_launch_refuses_while_the_half_loads_after_a_slow_service_stop
finish_run
