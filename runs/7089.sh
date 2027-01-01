#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: `ragon sync exclude` changes the file a linked config.toml leads to and keeps the link; Unix links only.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
copy_source ragon-rs
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
log="$RUN_EVIDENCE/sync-config.log"
(cd "$fixture/source/ragon-rs/sync" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target-sync" cargo test --lib config::) 2>&1 | tee "$log"
# By name, so a test that is gone or renamed cannot pass unnoticed.
for name in exclude_writes_the_file_a_linked_configuration_leads_to \
    exclude_adds_a_folder_once_and_keeps_the_rest_of_the_file exclude_keeps_the_configuration_private; do
    grep -qF "test config::tests::$name ... ok" "$log" || { echo "not green: $name"; exit 1; }
done
finish_run
