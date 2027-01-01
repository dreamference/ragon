#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 844 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_release_build_ci 00ae9cb569cbf4d4aeaf358b6bd3e63faff00f44 \
    'build / ragon-crates|Test every ragon-rs crate' \
    'build / ragon|Test the standalone ragon-rs crates in the export|Test the leaf ragon-rs crates' \
    --source '.github/workflows/release-build.yml#ragon-crates#Test every ragon-rs crate|RAGON_REQUIRE_CHROME: "1"' || exit 1
finish_run
