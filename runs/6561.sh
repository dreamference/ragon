#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6561 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_admin_local_reads.py::test_storage_usage_reports_the_system_volume_the_overview_warns_about || exit 1
copy_source desktop ragon-rs/web contracts dreamference/admin
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/vitest-deps.log"
npx vitest run src/admin/dashboardOpenArea.test.tsx -t 'disk_warning_opens_storage_for_the_warned_volume' \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 'disk_warning_opens_storage_for_the_warned_volume' || exit 1
finish_run
