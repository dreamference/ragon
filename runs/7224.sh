#!/usr/bin/env bash
# est_minutes=1 needs=none tools=python3.11,pytest,cc,openssl
set -euo pipefail

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7224}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7224 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
"$RUN_PYTHON" -m pytest -q tests/test_closed_model_port_fixture.py | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^2 passed in ' "$RUN_EVIDENCE/pytest.log"
finish_run
