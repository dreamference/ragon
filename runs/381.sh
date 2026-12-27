#!/usr/bin/env bash
# est_minutes=10
# The part of #381 that one DGX Spark (or another Linux host with Docker) can show without a
# second real machine: pairing over a real sshd in a throwaway container (push, add, remove) and
# the request path with the real accounts service behind its TLS gate. The installer is a
# stand-in, the request path's second machine is a sandbox on the same host, and nothing here
# proves two physical nodes, Mac, Windows or a messenger approval.
# A skipped test fails the run (one test of the non-Linux join excepted): a skip would leave the
# claim unproven.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD 2>/dev/null || cat .source-commit 2>/dev/null || echo unknown)
log=$(mktemp) || exit 1
result=FAIL
if [[ $(uname -s) == Linux ]] && docker info >/dev/null 2>&1; then
    RAGON_SSHD_CONTAINER_TESTS=1 "${RAGON_RUN_PYTHON:-python3}" -m pytest -q -rs -p no:cacheprovider \
        tests/test_node_pairing.py tests/test_e2e_node_request.py tests/test_e2e_node_join.py \
        tests/test_pairing_requests.py tests/test_secondary_pairing.py \
        tests/test_pairing_commands.py tests/test_node_run_through_serve_job.py 2>&1 | tee "$log"
    status=${PIPESTATUS[0]}
    if [[ $status == 0 ]] && ! grep '^SKIPPED' "$log" | grep -qv 'Linux has the join$'; then
        result=PASS
    fi
else
    echo "Needs Linux with a usable Docker daemon."
fi
rm -f "$log"
printf 'RUN-RESULT issue=381 result=%s platform=%s-%s head=%s needs=none\n' \
    "$result" "$(uname -s)" "$(uname -m)" "$head"
[[ $result == PASS ]]
