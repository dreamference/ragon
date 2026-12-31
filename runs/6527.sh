#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=platform-specific kit=none tools=cargo,node,npm
# covers: Windows Admin starts the native worker and explains entry without a node identity.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6527 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs desktop
rm -- "$fixture/source/ragon-rs/Cargo.toml"
for name in \
    admin::runtime::tests::windows_admin_mode_starts_the_native_runner \
    admin::runtime::windows_web_without_its_own_node_identity_explains_admin_entry; do
    cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
        -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact \
        2>&1 | tee "$RUN_EVIDENCE/${name##*::}.log"
    expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name"
done
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
name='explains the missing Windows node identity before opening Admin'
npm test -- src/admin/shell.test.ts -t "$name" --maxWorkers=4 \
    --reporter=json --outputFile="$RUN_EVIDENCE/6527-entry-ui.json"
expect_vitest_passes "$RUN_EVIDENCE/6527-entry-ui.json" 1 "$name"
finish_run
