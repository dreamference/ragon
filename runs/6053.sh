#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
# covers: a linked desktop stays its account's first place while the relay's own accounts lookup fails, asked at the primary
# and at a secondary; a watch, a device's grant and a refused credential get nothing from that.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6053 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
suite=tests/test_model_gate_relay_place.py
run_pytest 7 \
    "$suite::test_a_linked_host_stays_first_when_controller_identity_lookup_fails" \
    "$suite::test_a_watch_and_a_devices_grant_still_need_the_relays_own_lookup" \
    "$suite::test_a_credential_that_the_relays_lookup_refuses_reaches_no_linked_host"
finish_run
