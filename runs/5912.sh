#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared tools=pytest,python3.11,openssl
# covers: With a cap of one session, the turns of two remote accounts on the shared app-server get a seat each, and a second session of the first account waits.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5912 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts dreamference ragon-rs scripts specs tests pyproject.toml setup.py
cd "$fixture/source"
suite=tests/test_model_gate_app_server.py
run_pytest 6 \
    "$suite::test_two_remote_accounts_use_separate_frontdoor_caps" \
    "$suite::test_a_turn_named_without_the_app_servers_credential_is_its_senders" \
    "$suite::test_a_call_into_a_running_turn_leaves_it_with_who_began_it" \
    "$suite::test_the_app_server_and_the_gate_share_one_private_credential" \
    tests/test_model_gate_router_wiring.py::test_a_turn_begun_over_a_router_attach_is_known_as_its_accounts

# The control: when the gate learns no turn, the same check is red at the second account's seat.
turns=dreamference/vllm_server/model_gate_turns.py
line='self.remember(self.turns, name, self.turns.get(name, account))'
[[ $(grep -Fc "$line" "$turns") == 1 ]]
sed -i "s/$line/pass/" "$turns"
! grep -Fq "$line" "$turns" || exit 1
if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/control" \
    "$suite::test_two_remote_accounts_use_separate_frontdoor_caps" > "$RUN_EVIDENCE/control.log" 2>&1; then
    printf 'The caps are separate although the gate learnt no turn\n' >&2
    exit 1
fi
grep -Fq "the second account waits on the first account's cap" "$RUN_EVIDENCE/control.log"
finish_run
