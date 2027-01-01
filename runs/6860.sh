#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: Paired Matrix and Discord chats get the model's answer on a node with accounts, through the built ragon.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6860 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 2 tests/test_messenger_discord_round_trip.py tests/test_messenger_bound_round_trip.py::test_a_paired_matrix_chat_gets_the_models_answer || exit 1
finish_run
