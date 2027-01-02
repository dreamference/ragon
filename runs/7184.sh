#!/usr/bin/env bash
# est_minutes=1 needs=none tools=python3.11,pytest,jq
# A relay box set up before the rename: a stand-in box holds the former service. The status names it,
# and setup, renewal and removal refuse and change nothing until it was moved by hand. No real box
# and no login.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7184}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7184 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
python3 -m pytest -q tests/test_remote_old_relay_service.py | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^111 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
