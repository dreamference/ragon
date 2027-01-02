#!/usr/bin/env bash
# est_minutes=8 needs=clean-install platform=linux,spark scope=platform-specific tools=python3.11,sudo,apt-get,ip
# covers: The supervised Matrix bridge over TLS at an overlay address, and the bridge on the homeserver of
# `ragon-admin matrix start` and `add-user`, over the real socket proxy and socat.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6872 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install' || exit 1
# The product's own container, units and overlay interface are made here.
require_throwaway_vm || block_run 'the product installs its homeserver, which needs a throwaway Linux guest'
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
if ! python3 -c 'import ensurepip' 2>/dev/null; then
    sudo -n apt-get update -q
    sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends python3-venv
fi
prepare_run_python || exit 1
cd "$RUN_REPO"
RAGON_MATRIX_DISPOSABLE=1 bash scripts/messenger_live/matrix_bridge.sh 2>&1 |
    tee "$RUN_EVIDENCE/provisioned.log" || exit 1
sudo -n ip address add 100.64.0.1/32 dev lo
run_pytest 2 tests/test_messenger_matrix_supervised.py || exit 1
finish_run
