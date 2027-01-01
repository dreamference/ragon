#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=7116
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 7116 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_secondary_pairing.py::test_pairing_by_address_pins_the_approved_accounts_authority
finish_run
