#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac kit=none hosted=true
# Row #849 requires the daemon tests to pass against the actual Mac engine artifact in CI.
# The release candidate is not read: its version is the pinned one, so the staged engine ships and this job is skipped.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 1018 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $RUN_PLATFORM == mac ]] || exit 1
check_ci release-dry-run.yml efd0a5504ad9752199a27a7272590613a5a623e4 \
    'build / mac-engine / Image-search daemon (packed runtime)|The daemon embeds and searches' \
    --source '.github/workflows/mac-engine.yml#image-daemon|runs-on: macos-26' \
    '.github/workflows/mac-engine.yml#image-daemon|name: ragon-engine-macos-arm64' \
    '.github/workflows/mac-engine.yml#image-daemon#The daemon embeds and searches|RAGON_RELEASE_GATE: "1"' \
    '.github/workflows/mac-engine.yml#image-daemon#The daemon embeds and searches|tests/test_mac_image_daemon_real.py' \
    '.github/workflows/mac-engine.yml#image-daemon#The daemon embeds and searches|The two Mac image daemon tests did not both pass' || exit 1
finish_run
