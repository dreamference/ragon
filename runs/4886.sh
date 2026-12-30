#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4886 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
launcher=$(linux_launcher)
mkdir -p "$fixture/home" "$fixture/codex"
cd "$fixture"
status_args=(env -i "PATH=$PATH" "HOME=$fixture/home" "CODEX_HOME=$fixture/codex" "$launcher" airgapped)
rc=0
"${status_args[@]}" --json --json > "$RUN_EVIDENCE/repeated-json.log" 2>&1 || rc=$?
[[ $rc == 2 ]]
grep -Fq 'ragon airgapped --json' "$RUN_EVIDENCE/repeated-json.log"
"${status_args[@]}" --cwd "$fixture" --json > "$RUN_EVIDENCE/single-json.log"
python3 -c 'import json, sys; json.load(sys.stdin)' < "$RUN_EVIDENCE/single-json.log"
finish_run
