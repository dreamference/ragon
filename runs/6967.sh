#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=required tools=python3.11
# covers: `ragon update` on a secondary stops and disables the chat and Matrix bridges, names the primary and the way to set each up there, keeps that in bridges-moved.txt, names the command for what it cannot stop, calls Matrix stopped only when its homeserver and the way in to it are, tries a failed stop again, does it once for two updates at once, and leaves the bridges of a primary and a single node on.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6967 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
require_kit
cd "$RUN_REPO"
RAGON_LINUX_UPDATE_BIN=$(linux_launcher)
export RAGON_LINUX_UPDATE_BIN
prepare_run_python
run_pytest 20 tests/test_update_secondary_bridges.py
finish_run
