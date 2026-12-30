#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6233 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cp -R "$RUN_REPO/ragon-rs/"{supervisor,airgapped,log,safegit,node-package,vectors} "$fixture/"
test=sidecar_run::tests::a_stop_published_during_collection_survives_the_scan
cargo test --manifest-path "$fixture/supervisor/Cargo.toml" --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
finish_run
