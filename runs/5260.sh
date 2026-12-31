#!/usr/bin/env bash
# Tracker #5260: when the pairing queue is full and a node was turned away, the CLI list and the Admin page say so.
# A real accounts service and CLI on loopback, and the mounted page over a stand-in transport; no GPU or model.
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5260 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_pairing_requests.py
run_pytest 2 "$file::test_primary_cli_says_when_a_full_queue_turned_a_node_away" \
    "$file::test_queue_reports_overflow_once_per_episode"
cd desktop/ui
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npx vitest run src/admin/pages/nodes/pairing src/admin/languages.test.ts 2>&1 | tee "$RUN_EVIDENCE/vitest.log"
finish_run
