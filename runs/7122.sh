#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
export RUN_PYTHON=${RUN_PYTHON:-python3.11}
start_run 7122 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" - <<'CHECK'
import sys
from pathlib import Path

assert sys.version_info[:2] == (3, 11)
script = Path("scripts/as_team.py")
compile(script.read_bytes(), str(script), "exec")
CHECK
finish_run
