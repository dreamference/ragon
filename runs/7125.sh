#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark kit=release scope=shared tools=npm,node,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7125 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
require_kit
copy_source desktop ragon-rs/web
prepare_linux_desktop
export RAGON_REAL_E2E=1 RAGON_E2E_ADVISOR=1
run_playwright advisor-panel 2 'real-app\.e2e\.ts$' --grep '#7125'
finish_run
