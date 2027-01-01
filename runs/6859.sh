#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: `ragon signal setup`, linked and with its own number, and two users' bridges get the model's answer through the built ragon.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6859 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
# `ragon signal setup` refuses a machine that has a bridge, so such a box cannot show this.
for bridge in /var/lib/ragon-signal*; do
    [[ ! -e $bridge ]] || block_run "this machine has a Signal bridge of its own: $bridge"
done
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 3 tests/test_messenger_signal_round_trip.py -k 'not sidecar' || exit 1
finish_run
