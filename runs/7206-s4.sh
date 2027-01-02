#!/usr/bin/env bash
# Tracker #7206, step 4: the root helper's authority lives 30 years and is issued again in time, its list is made again
# before its end, a revoked key gets nothing, and a restore leaves one whole authority with its mark. Uses temporary folders, a clock of its own and no root.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7206 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 79 tests/test_certificate_authority_life.py tests/test_certificate_revocations.py \
    tests/test_certificate_restore.py \
    tests/certificates/test_clock.py tests/test_cluster_certificates.py::test_the_authority_outlives_what_it_signed
finish_run
