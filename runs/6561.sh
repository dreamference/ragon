#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6561 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python
cd "$RUN_REPO"
run_pytest 9 tests/test_admin_local_reads.py -k 'system_volume or two_volumes' || exit 1
copy_source desktop ragon-rs/web contracts dreamference/admin
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/vitest-deps.log"
npx vitest run src/admin/dashboardOpenArea.test.tsx -t 'disk_warning_opens_storage_for_the_warned_volume' \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 'disk_warning_opens_storage_for_the_warned_volume' || exit 1
npx vitest run src/admin/pages/dashboard/dashboard.test.ts -t 'names_the_measured_volume' \
    --reporter=verbose --reporter=json --outputFile="$RUN_EVIDENCE/vitest-alert.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest-alert.json" 1 'names_the_measured_volume' || exit 1
npx vitest run src/admin/pages/storage/usage.test.ts -t 'keeps the home reading' \
    --reporter=verbose --reporter=json --outputFile="$RUN_EVIDENCE/vitest-usage.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest-usage.json" 1 'keeps the home reading' || exit 1
finish_run
