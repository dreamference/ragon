#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo,npm,node
# An automation whose ragon.toml cannot be read is listed as invalid; no edit, resume or removal writes or moves its files.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6145 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs desktop/electron desktop/shared
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
prove() { # crate, test file, test
    cargo test --manifest-path "$fixture/source/ragon-rs/$1/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}" --test "$2" -- --exact "$3" 2>&1 |
        tee "$RUN_EVIDENCE/$1.log"
    expect_cargo_pass "$RUN_EVIDENCE/$1.log" "$3"
}
prove automations-sched api an_unreadable_sidecar_refuses_a_patch_and_a_delete_and_keeps_both_files
prove automations automations an_unreadable_sidecar_refuses_every_change_and_the_removal
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/npm.log"; exit 1; }
name='bug #6145'
npx vitest run src/automations.test.ts -t "$name" --reporter=json --outputFile="$RUN_EVIDENCE/desktop.json"
expect_vitest_passes "$RUN_EVIDENCE/desktop.json" 5 "$name"
finish_run
