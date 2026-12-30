#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5642 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs .github/workflows/messengers-e2e.yml
cd "$fixture/source"
# Use the same standalone bridge workspace as the messenger workflow.
sed -n "/cat > ragon-rs\/Cargo.toml <<'TOML'/,/^          TOML$/p" \
    .github/workflows/messengers-e2e.yml | sed 's/^          //' > "$fixture/workspace.sh"
test -s "$fixture/workspace.sh"
bash "$fixture/workspace.sh"
cd ragon-rs
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
name=identify_limit_reports_supported_recovery
cargo test -j "${CARGO_BUILD_JOBS:-6}" -p ragon-chat --test discord -- --exact "$name" \
    2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
