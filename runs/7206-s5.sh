#!/usr/bin/env bash
# Tracker #7206, step 5: the door's and the nodes' certificates and the revocation list are renewed in time, also
# after 900 days off, by the daily run, the door's start and a node's first contact; a wrong clock renews nothing,
# and helper and code of the last release work with these. Uses temporary folders, a clock of its own and no root.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7206 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 78 tests/test_certificate_clock_cluster.py tests/test_certificate_wrong_clock.py \
    tests/test_certificate_warning.py tests/test_certificate_revocations.py \
    tests/test_certificate_old_versions.py tests/test_certificate_kept_pairs.py tests/test_certificate_delivery.py
finish_run
