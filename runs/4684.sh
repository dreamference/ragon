#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 4684 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# Desk bundles runs the Windows cross-packager on a hosted Linux runner.
check_ci desk-bundles.yml aac8f2865932b1b62464c4664b750c8a920649f7 \
    'x86_64-pc-windows-msvc|Build the archive|Check the archive against its checksum line' || exit 1
finish_run
