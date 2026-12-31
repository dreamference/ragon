#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm,cargo
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6387 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs contracts website/src/languages.json
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection="#6387"
npm test -- src/AutomationsPanel.test.tsx -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 3 "$selection"
# Without `ragon web` the app's main process answers the list from the store.
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm-electron.log" 2>&1
npm test -- src/automations.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/electron.json" >"$RUN_EVIDENCE/electron.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 1 "$selection"
# The zone comes from the scheduler's list answer: a leaf crate, built outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
rust_test=the_list_names_the_zone_of_the_schedules_this_machine_runs
(cd "$fixture/source/ragon-rs" &&
    cargo test --release -j 4 --manifest-path automations-sched/Cargo.toml --test api "$rust_test" -- --exact) \
    > "$RUN_EVIDENCE/cargo.log" 2>&1
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$rust_test"
finish_run
