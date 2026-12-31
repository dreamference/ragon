#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared tools=python
set -eu
cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
result=FAIL
trap 'printf "RUN-RESULT issue=6619 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"; [ "$result" = PASS ] || exit 1' EXIT
"${RAGON_TEST_PYTHON:-${RUN_PYTHON:-python3}}" -m pytest -q \
    tests/test_release_install.py::test_a_dmg_that_does_not_mount_leaves_the_terminal_agent_installed \
    tests/test_release_install.py::test_a_deb_that_will_not_unpack_leaves_the_client_installed_and_the_step_failed \
    tests/test_release_install.py::test_client_app_swap_failure_reports_error_and_exits_nonzero
result=PASS
