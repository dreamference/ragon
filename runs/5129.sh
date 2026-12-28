#!/usr/bin/env bash
# est_minutes=3 needs=none platform=spark scope=shared tools=python3.11,bwrap,openssl
# covers: the release gate's executor tests against the built ragon in its install folder, where the test guard
# used to refuse it. The install folder is one of a home made here, never the machine's.
# test_forward_registers_a_running_executor_until_the_forwarder_exits starts too, but then expects an answer the gate
# no longer gives: that is tracker #4809 and is not judged here.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5129 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

require_kit || exit 1
launcher=$(linux_launcher) || exit 1
prepare_run_python || exit 1
export HOME="$fixture/home"
installed="$HOME/.local/share/dreamference/ragon/bin"
mkdir -p "$installed" || exit 1
find "$(dirname "$launcher")" -maxdepth 1 -type f -exec cp -- {} "$installed/" \; || exit 1
test -x "$installed/ragon" || exit 1
export RAGON_TEST_EXEC_REGISTRY_BINARY="$installed/ragon"
cd "$RUN_REPO"
run_pytest 17 tests/test_exec_server_sign_in.py \
    tests/test_model_gate_exec_registry.py::test_pinned_executor_reads_remote_fixture_and_reconnects \
    tests/test_model_gate_exec_registry.py::test_forward_registers_nothing_with_the_switch_off \
    tests/test_built_ragon.py::test_the_executor_tests_start_the_installed_ragon_they_are_given
finish_run
