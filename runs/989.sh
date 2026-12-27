#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 989 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_ci release-dry-run.yml 5236cd0b763315a6e1faeca3ce7ddf2e4d4665f6 \
    'build / test|~Install the programs the remote tests run|~Test' \
    --source '.github/workflows/release-build.yml#test#Test|RAGON_SSHD_CONTAINER_TESTS: "1"' \
    '.github/workflows/release-build.yml#test#Test|RAGON_REQUIRE_SSHD_CONTAINER: "1"' \
    '.github/workflows/release-build.yml#test#Test|run: python -m pytest tests/ -q -n auto --dist worksteal' || exit 1
finish_run
