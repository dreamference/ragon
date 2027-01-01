#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,python3.11
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7217}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
source "$RUN_REPO/runs/common.bash"

cleanup_run() {
    if [[ -n ${temporary_evidence:-} ]]; then
        rm -rf -- "$temporary_evidence"
    fi
}

if [[ -z ${RUN_EVIDENCE:-} ]]; then
    temporary_evidence=$(mktemp -d)
    export RUN_EVIDENCE="$temporary_evidence"
fi
start_run 7217 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" \
    desktop/electron/e2e/real-accounts-gate.py dreamference tests/test_desktop_accounts_gate.py |
    tar -xf - -C "$fixture/source"
prepare_run_python
cd "$fixture/source"
run_pytest 1 --noconftest tests/test_desktop_accounts_gate.py::test_accounts_gate_retries_a_taken_probe_port
finish_run
