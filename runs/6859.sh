#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=python3.11,bwrap
# covers: `ragon signal setup`, linked and with its own number, and two users' bridges get the model's answer through the built ragon; and the sidecar command by itself on Linux.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6859 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
# Setup gets a scratch /var/lib and /run through bwrap; a box that refuses it cannot show this.
/usr/bin/bwrap --dev-bind / / true || block_run 'bwrap may not make a user namespace on this machine'
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 4 tests/test_messenger_signal_round_trip.py || exit 1
finish_run
