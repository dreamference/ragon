#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=pytest
# covers: the fleet test's helper waits longer than the product does, so a member that refuses a connection and one that
# drops it are both reported as unreachable. A listener with a full queue drops the connection (Linux).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6813 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --runxfail tests/test_admin_fleet_release.py \
    -k 'closed_port or drops_the_connection'
finish_run
