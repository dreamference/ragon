#!/usr/bin/env bash
# est_minutes=5 needs=none platform=spark scope=shared
# covers: the release gate's attaches to the built ragon's app-server (T12 t4, t6, t9 and the T4 front door) from a
# temporary folder longer than a Unix socket path. The gate's executor tests are another fault and are not judged here.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5115 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

require_kit || exit 1
ragon="$RUN_KIT/bin/ragon"
if [[ ! -x $ragon ]]; then
    ragon="$RUN_KIT/ragon"
fi
test -x "$ragon" || exit 1
command -v openssl strace || exit 1
prepare_run_python pexpect pyte || exit 1
cd "$RUN_REPO"
long="$fixture/$(printf 'd%.0s' {1..120})"
mkdir -p "$long" || exit 1
export RAGON_CONFORM_RAGON="$ragon" RAGON_REQUIRE_CONFORM=1 RAGON_CONFORM_HERMETIC_PRIMARY=1
unset RAGON_CONFORM_CODEX
run_pytest 6 --basetemp="$long/pytest" \
    tests/test_remote_conform_wait.py::test_a_gated_run_attaches_from_a_folder_longer_than_a_socket_path \
    tests/test_remote_conform_t12.py::test_t12_the_app_server_connects_only_to_the_primary \
    tests/test_remote_conform_t2_t10.py::test_t4_the_front_door_carries_the_session_script_as_codex_does
finish_run
