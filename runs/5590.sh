#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared tools=python3
# Exercise launcher startup with a fresh explicit CODEX_HOME, without a model.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5590 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
if [[ $RUN_PLATFORM == mac ]]; then
    ragon="$RUN_KIT/bin/ragon"
else
    ragon=$(linux_launcher)
fi

home="$fixture/home"
custom="$fixture/custom/agent"
mkdir -p "$home/.codex" "$fixture/tmp"
printf '{}\n' > "$home/.codex/history.jsonl"
HOME="$home" TMPDIR="$fixture/tmp" CODEX_HOME="$custom" \
    "$ragon" exec --help < /dev/null > "$RUN_EVIDENCE/exec-help.log" 2>&1
test -d "$custom"
test ! -e "$custom/history.jsonl"
test ! -e "$home/.ragon"
python3 - "$custom" <<'PYTHON'
import stat
import sys
from pathlib import Path

home = Path(sys.argv[1])
for folder in (home, home.parent):
    mode = stat.S_IMODE(folder.stat().st_mode)
    if mode != 0o700:
        sys.exit(f"{folder.name}: expected mode 0700, got {mode:04o}")
PYTHON
finish_run
