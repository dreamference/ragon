#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none
# A first Linux node is advised to be on a cable and to stay on, with what the machine says of its Wi-Fi and battery;
# a look that gets no answer changes nothing, and a client, a joining node and a second run are not advised.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5572 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 24 tests/test_release_install.py -k 'advised_to_be_on_a_cable or does_not_say_how_it_is_connected or only_a_first_machine_is_advised or requests_pairing_and_serves_nothing or with_no_primary_becomes_the_first_machine'
finish_run
