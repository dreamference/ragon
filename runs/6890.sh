#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=bwrap,systemd-run,python3.11
# Issue #6890: a node stops, starts again and loses its primary, and its people stay signed in.
# The kit's ragon and app-server against the real accounts service and gate on loopback; `ragon-admin server start` and
# `server stop` under a systemd user manager of their own, in a network and process namespace of their own.
# The model is a stand-in, and so are Docker and the GPU of the two commands.
# RAGON_E2E_RAGON replaces the kit's ragon, RUN_PYTHON a Python with the test packages (RUN_PYTHON_READY=1).
# covers: sign-in at a secondary, its primary away and back, the unit stopped and started, two people after a restart.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6890 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit
    RAGON_E2E_RAGON=$(linux_launcher)
fi
if [[ ${RUN_PYTHON_READY:-} == 1 ]]; then select_run_python; else prepare_run_python; fi
export RAGON_E2E_RAGON
"$RAGON_E2E_RAGON" --version < /dev/null | tee "$RUN_EVIDENCE/version.log"
export RAGON_E2E_REQUIRE=1
run_pytest 4 tests/test_accounts_restart_and_outage.py tests/test_accounts_service_unit.py
finish_run
