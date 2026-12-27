#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 246 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# This proves creation and upload. Independent signature verification is a follow-up.
check_ci release-dry-run.yml 06ca5454ad950c04dadeb4bf1536989b091fcb66 \
    'attest|Hash the dry-run assets|Attest build provenance|Run actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02' \
    --source '.github/workflows/release-dry-run.yml#attest|name: dry-run-build-provenance' || exit 1
finish_run
