#!/usr/bin/env bash
# est_minutes=45 needs=none platform=mac scope=shared kit=none tools=cargo,git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5685 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
export_codex || exit 1
unset RAGON_VERSION
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-launcher --test launcher_entry -j 4 \
    checkout_bundle_with_matching_install_record_can_uninstall 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
grep -Eq 'test result: ok\. 1 passed; 0 failed' "$RUN_EVIDENCE/cargo.log"
finish_run
