#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
# covers: a rerun of remote setup that fails on the box leaves a tunnel that worked switched on and running; a failed control-plane stage leaves it off and says so.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6218 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/remote_setup.rs" "$fixture/src/codex-rs/ragon/src/remote_setup.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    remote_join::primary::setup::tests::a_rerun_that_fails_on_the_box_leaves_a_working_tunnel_on
    remote_join::primary::setup::tests::a_stage_that_fails_keeps_the_tunnel_off_and_says_it
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
