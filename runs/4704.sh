#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=bash,node,npm,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4704 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/vscode desktop docs/dev/release-gate-7.md ragon-rs/web contracts website/src/languages.json LICENSE
export RAGON_GATE_7_SOURCE="$fixture/source"
export npm_config_audit=false npm_config_fund=false VITEST_MAX_WORKERS=4
"${RUN_PYTHON:-python3}" -m pytest -q -s -rx "$fixture/source/ide/vscode/test/test_release_gate_7.py" |
    tee "$RUN_EVIDENCE/gate-7-ide.log"
grep -Eq '^1 passed(, [0-9]+ warnings?)? in ' "$RUN_EVIDENCE/gate-7-ide.log"
finish_run
