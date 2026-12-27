#!/usr/bin/env bash
# est_minutes=3
# The tests create and clean up their own Linux sshd container. Docker must be available.
set -u

result=FAIL
head=unknown
platform="$(uname -s)-$(uname -m)"
if cd "$(dirname "$0")/.."; then
    head=$(git rev-parse HEAD 2>/dev/null || cat .source-commit 2>/dev/null || echo unknown)
    if RAGON_SSHD_CONTAINER_TESTS=1 RAGON_REQUIRE_SSHD_CONTAINER=1 \
        "${RAGON_RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider \
        tests/test_node_pairing.py::test_node_push_with_an_existing_key_on_a_real_sshd_leaves_only_the_locked_key_added \
        tests/test_node_pairing.py::test_node_push_with_a_one_time_password_is_interrupted_and_retried_on_a_real_sshd \
        tests/test_cluster_upgrade.py::test_a_node_that_stays_silent_is_asked_four_times_and_left_to_the_daily_run; then
        result=PASS
    fi
fi

printf 'RUN-RESULT issue=4987 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$platform" "$head"
[[ $result == PASS ]]
