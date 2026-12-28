#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none hosted=true
# covers: row #259, the workflow half: on an Apple silicon runner the packaged app with its bundled ragon opens its first
# window, and the same app with a page that throws before its first render fails the session. macos_qa.sh is not judged here.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 1016 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
preview='.github/workflows/mac-preview.yml#build'
broken='A build that throws before its first render fails the session'
check_ci release-dry-run.yml 0591821fb3c66c5dc9a004ebaccbf02c0b819c2e \
    "build / desktop-mac / Mac preview - arm64|Start the app|$broken" \
    --source "$preview#Start the app|run: scripts/macos/audit_session.sh \"\$APP\"" \
    "$preview#$broken|scripts/macos/audit_session.sh \"\$APP\" > \"\$log\" 2>&1 || status=\$?" \
    "$preview#$broken|if [[ \"\$status\" -eq 0 ]]; then" \
    "$preview#$broken|grep -qF \"\$thrown\" \"\$log\"" \
    'scripts/macos/audit_session.sh|no bundled ragon process was seen during the session' || exit 1
finish_run
