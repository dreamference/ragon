#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 1321 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# Hosted equivalent. The self-hosted Mac requirement has its own tracker issue.
check_ci release-dry-run.yml 0b803c848955daeccd42955b2782584657b8b94f \
    'build / Packaged Stop and Revert (macOS)|Run real Stop and Revert from the release DMG' \
    --source \
    ".github/workflows/release-build.yml#desktop-stop-revert-mac#Run real Stop and Revert from the release DMG|grep -Eq '^ +2 passed" || exit 1
finish_run
