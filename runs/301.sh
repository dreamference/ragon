#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 301 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_ci release-dry-run.yml 096207ee51121bce0034de89a802fbe89acbfc44 \
    'build / web-account-e2e / account-page|Require the release build artifact ID|Account page in a browser' \
    --source '.github/workflows/web-account-e2e.yml#account-page#Account page in a browser|RAGON_E2E_REQUIRE: "1"' \
    '.github/workflows/web-account-e2e.yml#account-page#Account page in a browser|tests/test_web_ask_browser_gated.py -q' \
    '.github/workflows/web-account-e2e.yml#account-page#Account page in a browser|RAGON_BROWSER_E2E_MODULES: ${{ runner.temp }}/pw' || exit 1
finish_run
