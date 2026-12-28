#!/usr/bin/env bash
# est_minutes=12 needs=none needs.mac=screen platform=mac,linux scope=platform-specific tools=npm
# covers: Unit request fields and packaged approval and routing smoke. Packaged checks do not assert additionalPermissions, grantRoot, or synced network host.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
needs=none
if [[ ${RUN_PLATFORM:-} == mac ]]; then
    needs=screen
fi
start_run 3802 "RUN-RESULT issue=%s result=%s platform=%s head=%s needs=$needs" || exit 1

copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
selection='shows every field of a request|shows .* of a waiting approval'
npm test -- src/AppApproval.test.tsx src/SyncedView.test.tsx \
    -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/cards.json"
expect_vitest_passes "$RUN_EVIDENCE/cards.json" 5 "$selection" || exit 1

require_kit || exit 1
if [[ $RUN_PLATFORM == linux ]]; then
    require_linux || exit 1
    prepare_linux_desktop
    export RAGON_REAL_BIN
    RAGON_REAL_BIN="$(dirname "$RAGON_GATE_APP")/resources/ragon"
    test -x "$RAGON_REAL_BIN"
    RAGON_RELEASE_GATE=1 npm test -- src/sync-host.real.test.ts \
        --reporter=json --outputFile="$RUN_EVIDENCE/sync.json"
    expect_vitest_passes "$RUN_EVIDENCE/sync.json" 3 || exit 1
    RAGON_REAL_E2E=1 run_playwright packaged 3 'real-gate-approval\.e2e\.ts$'
    finish_run
    exit
fi

require_mac_session || exit 1
# The installed service makes every account of a Mac a node, so no second home there can pair as another computer.
if [[ -d "/Library/Application Support/Ragon/node" ]]; then
    printf '%s\n' 'This Mac has a Ragon node installed; the run needs one without' >&2
    exit 1
fi
export RAGON_GATE_APP RAGON_REAL_BIN
RAGON_GATE_APP=$(mac_app)
RAGON_REAL_BIN="$(dirname "$RAGON_GATE_APP")/../Resources/ragon"
test -x "$RAGON_REAL_BIN"
unset RAGON_E2E_APP_ARGS
cd ../electron
install_js 2>&1 | tee "$RUN_EVIDENCE/electron-deps.log"
RAGON_RELEASE_GATE=1 npm test -- src/sync-host.real.test.ts \
    --reporter=json --outputFile="$RUN_EVIDENCE/sync.json"
expect_vitest_passes "$RUN_EVIDENCE/sync.json" 3 || exit 1
FORCE_COLOR=0 RAGON_REAL_E2E=1 npm run e2e -- 'real-gate-approval\.e2e\.ts$' --workers=1 --retries=0 \
    --output="$fixture/playwright" 2>&1 | tee "$RUN_EVIDENCE/packaged.log"
expect_playwright_passes "$RUN_EVIDENCE/packaged.log" 3 || exit 1
finish_run
