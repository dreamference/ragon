#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3.11
# covers: A node uninstall takes down the user units and containers of this install and keeps and names the rest.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5006 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
export_codex || exit 1
cmp "$RUN_REPO/ragon-rs/src/uninstall.rs" "$fixture/src/codex-rs/ragon/src/uninstall.rs"
cmp "$RUN_REPO/ragon-rs/src/uninstall_units.rs" "$fixture/src/codex-rs/ragon/src/uninstall_units.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
name=uninstall::tests::a_node_uninstall_stops_every_service_the_install_started
log="$RUN_EVIDENCE/launcher.log"
cargo test --release -p ragon-launcher --lib -- "$name" --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
