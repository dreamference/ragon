#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5956 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [ -z "${RUN_CODEX_WORKSPACE:-}" ]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
cmp "$RUN_REPO/ragon-rs/src/update.rs" ragon/src/update.rs
cmp "$RUN_REPO/ragon-rs/src/update_e2e.rs" ragon/src/update_e2e.rs
cmp "$RUN_REPO/ragon-rs/src/uninstall.rs" ragon/src/uninstall.rs
for test in update::e2e::a_newer_update_keeps_its_own_plugin_mirror \
    update::e2e::uninstall_finds_the_plugin_mirror_of_an_update_that_was_cut_off \
    uninstall::tests::a_bin_folder_without_install_shs_version_is_another_installers; do
    cargo test --release -p ragon-launcher --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/mirror-${test##*::}.log"
    expect_cargo_pass "$RUN_EVIDENCE/mirror-${test##*::}.log" "$test"
done
finish_run
