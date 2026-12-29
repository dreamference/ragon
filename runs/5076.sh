#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac,spark tools=npm,openssl
# Issue #5076: a client holds one sign-in, for one primary.
# Runs the kit's ragon against stand-in primaries on loopback, each case in a throwaway home of its own.
# A Mac with an installed node is kept out of the cases (runs/apart.bash).
# covers: first sign-in, replace, changed identity, a gate without proof, renewal, another address, another machine of the cluster, unreachable, sign-out, key and account, unattended key, old file, accounts off, another cluster.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5076 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit
source "$RUN_REPO/runs/apart.bash"
if [[ $RUN_PLATFORM == mac ]]; then
    ragon="$RUN_KIT/bin/ragon"
else
    ragon=$(linux_launcher)
fi
"$ragon" --version < /dev/null | tee "$RUN_EVIDENCE/version.log"
"${apart[@]}" python3 "$RUN_REPO/runs/5076.py" "$ragon" "$RUN_EVIDENCE" 2>&1 | tee "$RUN_EVIDENCE/cases.log"
copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
RAGON_REAL_BIN="$ragon" RAGON_RELEASE_GATE=1 "${apart[@]}" npm test -- src/sync-host.real.test.ts \
    --reporter=json --outputFile="$RUN_EVIDENCE/sync-host.json" 2>&1 | tee "$RUN_EVIDENCE/sync-host.log"
expect_vitest_passes "$RUN_EVIDENCE/sync-host.json" 3
finish_run
