#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 1311 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_ci release-dry-run.yml 85477f5c0ace5780540a94823991dec793deba03 \
    'build / Packaged Stop and Revert (macOS)|Run real Stop and Revert from the release DMG' \
    'build / Packaged Stop and Revert (Windows)|Install the release app|Run real Stop and Revert from the installed app' \
    --source \
    ".github/workflows/release-build.yml#desktop-stop-revert-mac#Run real Stop and Revert from the release DMG|grep -Eq '^ +2 passed" \
    ".github/workflows/release-build.yml#desktop-stop-revert-windows#Run real Stop and Revert from the installed app|grep -Eq '^ +2 passed" || exit 1
finish_run
