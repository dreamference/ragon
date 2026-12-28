#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none hosted=true
# Row 146 (Linux) requires the hosted release gate against the pinned NetBird server.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 843 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $RUN_PLATFORM == linux || $RUN_PLATFORM == spark ]] || exit 1
check_ci release-dry-run.yml d4a311c972518f7ee2f1ad47b9bce9cf8f8384bb \
    'build / ragon|Remote control plane against the real NetBird server' \
    --source '.github/workflows/release-build.yml#ragon#Prepare the native NetBird server tests|NETBIRD_SERVER_IMAGE: netbirdio/netbird-server:' \
    '.github/workflows/release-build.yml#ragon#Remote control plane against the real NetBird server|-p ragon-remote-node --test native_server' \
    '.github/workflows/release-build.yml#ragon#Remote control plane against the real NetBird server|bwrap --die-with-parent --unshare-net' \
    '.github/workflows/release-build.yml#ragon#Remote control plane against the real NetBird server|2 passed; 0 failed; 0 ignored;' || exit 1
finish_run
