#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: Telegram's topics, a group's owner and a stranger in it on Telegram, Discord, Matrix and Signal, and a named member's task on Discord and, in the room's folder, on Matrix, through the built ragon.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6866 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ $(git -C "$RUN_REPO" rev-parse --verify HEAD) != "$RUN_HEAD" ]]; then
    printf '%s\n' 'The harness checkout must match RUN_HEAD.' >&2
    exit 1
fi
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 8 tests/test_messenger_topics_and_groups.py || exit 1
finish_run
