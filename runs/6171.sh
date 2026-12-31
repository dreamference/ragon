#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
# covers: `ragon node remote tunnel` dials again ten seconds after each ssh exit, past the five exits after which the supervisor would hold the sidecar.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6171 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/remote_primary.rs" "$fixture/src/codex-rs/ragon/src/remote_primary.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    remote_join::primary::tests::the_tunnel_command_dials_again_after_each_ssh_exit_until_stopped
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
