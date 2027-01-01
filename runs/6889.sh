#!/usr/bin/env bash
# est_minutes=5 needs=none needs.mac=screen platform=linux,mac scope=platform-specific tools=npm,python3.11
# covers: the packaged app's first sign-in from an empty home, by password and by company, and a cold start after it. Windows: 6889.ps1.
# Tracker #6889: the choice among the primaries on the network, the first contact, a cancelled company sign-in and the next start each keep a test that fails without them.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
needs=none
if [[ ${RUN_PLATFORM:-} == mac ]]; then
    needs=screen
fi
start_run 6889 "RUN-RESULT issue=%s result=%s platform=%s head=%s needs=$needs" || exit 1
require_kit || exit 1
prepare_run_python
# The page a company sign-in opens is at the primary's fixed web port.
python3 -c 'import socket; socket.create_connection(("127.0.0.1", 3100), 2)' 2>/dev/null &&
    block_run 'port 3100 is in use: a Ragon node or another run of these rows is here'
copy_source desktop dreamference ragon-rs/web scripts tests
rows=("desktop-password-$RUN_PLATFORM" "desktop-company-$RUN_PLATFORM")
if [[ $RUN_PLATFORM == linux ]]; then
    require_linux || exit 1
    # The app reaches the primary it found at `<name>.local`, here this machine's own name.
    getent hosts "$(hostname -s).local" > /dev/null ||
        block_run 'this machine does not resolve its own .local name (libnss-mdns)'
    prepare_linux_desktop
else
    require_mac_session || exit 1
    RAGON_GATE_APP=$(mac_app)
    cd "$fixture/source/desktop/electron"
    install_js 2>&1 | tee "$RUN_EVIDENCE/electron-deps.log"
fi
node_modules/.bin/playwright install chromium 2>&1 | tee "$RUN_EVIDENCE/browser.log"
cd "$fixture/source"
for row in "${rows[@]}"; do
    python3 scripts/desktop_first_signin_check.py "$row" --app "$RAGON_GATE_APP" 2>&1 | tee "$RUN_EVIDENCE/$row.log"
done
finish_run
