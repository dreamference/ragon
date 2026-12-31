#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6581 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $RUN_PLATFORM == mac && $(uname -s) == Darwin ]]

cd "$RUN_REPO"
mkdir "$fixture/home"
export HOME="$fixture/home" PYTHONDONTWRITEBYTECODE=1
run_pytest 1 --noconftest \
    tests/test_mac_engine_tarball.py::test_a_built_tarball_is_signed_whole_and_nothing_of_it_is_started
finish_run
