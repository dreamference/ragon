#!/usr/bin/env bash
# est_minutes=5 needs=none needs.mac=screen platform=linux,mac scope=platform-specific tools=npm,python3.11
# covers: the packaged app's first sign-in from an empty home and a cold start after it. Linux: by password and by company. Mac: by password.
# Tracker #6889: the first contact, a cancelled company sign-in and the next start each keep a test that fails without them.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
needs=none
if [[ ${RUN_PLATFORM:-} == mac ]]; then
    needs=screen
fi
start_run 6889 "RUN-RESULT issue=%s result=%s platform=%s head=%s needs=$needs" || exit 1
require_kit || exit 1
prepare_run_python
copy_source desktop dreamference ragon-rs/web scripts tests
rows=(desktop-password-mac)
if [[ $RUN_PLATFORM == linux ]]; then
    require_linux || exit 1
    # The page a company sign-in opens is at the primary's fixed web port.
    python3 -c 'import socket; socket.create_server(("127.0.0.1", 3100)).close()' 2>/dev/null ||
        block_run 'port 3100 is in use: a Ragon node runs here'
    prepare_linux_desktop
    node_modules/.bin/playwright install chromium 2>&1 | tee "$RUN_EVIDENCE/browser.log"
    rows=(desktop-password-linux desktop-company-linux)
else
    require_mac_session || exit 1
    RAGON_GATE_APP=$(mac_app)
    cd "$fixture/source/desktop/electron"
    install_js 2>&1 | tee "$RUN_EVIDENCE/electron-deps.log"
fi
cd "$fixture/source"
for row in "${rows[@]}"; do
    python3 scripts/desktop_first_signin_check.py "$row" --app "$RAGON_GATE_APP" 2>&1 | tee "$RUN_EVIDENCE/$row.log"
done
finish_run
