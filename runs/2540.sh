#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
# covers: Uninstalling a Linux node takes only what the installer put there. The release build runs it with the launcher it ships:
# a test kit's launcher is a source build, and `ragon uninstall` refuses a source build before it looks at anything.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 2540 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_ci release-dry-run.yml 4859976ef5178bf1b014a36732597474b1bac809 \
    'build / ragon|Test Linux node install and uninstall' \
    --source \
    '.github/workflows/release-build.yml#ragon#Test Linux node install and uninstall|test -x "$RAGON_TEST_BINARY"' \
    '.github/workflows/release-build.yml#ragon#Test Linux node install and uninstall|python -m pytest -q tests/test_node_uninstall.py' || exit 1
finish_run
