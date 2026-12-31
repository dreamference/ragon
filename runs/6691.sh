#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac,linux scope=platform-specific:mac kit=none tools=git,python3.11,pytest
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6691}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6691 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
select_run_python
cd "$RUN_REPO"
PYTHONPATH="$RUN_REPO" "$RUN_PYTHON" -m pytest tests/test_siglip_onnx_server.py -k exits_the_daemon -q -p no:cacheprovider 2>&1 |
    tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^4 passed, [0-9]+ deselected in ' "$RUN_EVIDENCE/pytest.log"
finish_run
