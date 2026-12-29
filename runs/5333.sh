#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none
# covers: the forge build clones the source again when the server cuts the connection, three times at most.
# Not shown: a real cut. git, curl and tar are stand-ins; no build.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5333 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 2 tests/test_forge_native.py::test_the_build_clones_again_when_the_server_cuts_the_connection
finish_run
