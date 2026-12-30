#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark kit=none scope=shared tools=cargo,npm,node
# The primary keeps its list with a paired computer off; the command line and Scheduled name that computer.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6060 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts specs .github desktop
# The launcher manifest requires the parent Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
check() {
    local crate=$1 file=$2 name=$3
    cargo test --manifest-path "ragon-rs/$crate/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
        --test "$file" -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/$crate.log"
    expect_cargo_pass "$RUN_EVIDENCE/$crate.log" "$name"
}
check web automations_primary offline_uncached_owner_preserves_local_index
check automations-cli cli list_names_the_owners_missing_from_a_partial_index
cd desktop/ui
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npx vitest run --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/ui.json" \
    src/AutomationsPanel.test.tsx -t '#6060' 2>&1 | tee "$RUN_EVIDENCE/ui.log"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 1 '#6060'
finish_run
