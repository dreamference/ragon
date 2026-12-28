#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 1212 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The tracker records the test runs. The last open box is the release note.
grep -Fq 'The other sign-in refresh limits of 0.9.11 are fixed too:' \
    "$RUN_REPO/specs/DREAMFERENCE_RELEASE_0.9.12.md" || exit 1
finish_run
