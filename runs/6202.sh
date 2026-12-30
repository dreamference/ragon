#!/usr/bin/env bash
# est_minutes=35 needs=none platform=mac scope=platform-specific kit=none tools=cargo,python3.11
# The Mac engine settings reach the engine command and the sudo line of install.sh.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6202 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_install_mac_node.py::test_the_engine_settings_reach_the_service_through_sudo
cd "$RUN_REPO"
rm -rf -- "$fixture/source"
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
for name in mac_engine::tests::the_neural_engine_setting_is_written_into_the_engine_command \
    mac_engine::tests::a_command_it_names_repeats_what_was_typed_and_not_the_engine_added_here; do
    cargo test --release -p ragon-launcher --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
