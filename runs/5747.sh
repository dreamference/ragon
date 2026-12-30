#!/bin/bash
# est_minutes=3 needs=none platform=linux scope=shared kit=release tools=python3.11,bwrap
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5747 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
cd "$RUN_REPO"
require_kit
RAGON_TEST_BINARY="$RUN_KIT/bin/ragon"
[[ -x $RAGON_TEST_BINARY ]] || RAGON_TEST_BINARY="$RUN_KIT/ragon"
test -x "$RAGON_TEST_BINARY"
export RAGON_TEST_BINARY
prepare_run_python
run_pytest 2 tests/test_node_uninstall.py::test_partial_node_install_can_be_removed_before_node_id
finish_run
