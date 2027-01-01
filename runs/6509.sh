#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6509 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]] || block_run "the cluster fixture requires Linux"
cd "$RUN_REPO"
prepare_run_python 'tzlocal>=5.0'
# The certificate subprocesses need a Docker command for fixture nodes with no containers.
mkdir "$fixture/bin"
printf '%s\n' '#!/bin/sh' 'exit 1' > "$fixture/bin/docker"
chmod +x "$fixture/bin/docker"
export PATH="$fixture/bin:$PATH"
run_pytest 2 tests/test_front_door.py::test_a_client_that_leaves_the_queue_gives_its_place_to_the_next
finish_run
