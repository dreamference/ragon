#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5616 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
for name in unknown_root_option_skips_model_discovery \
    claude_tui_permission_flags_survive_early_validation invalid_options_skip_model_discovery \
    saved_compat_tui_permission_flags_survive_early_validation \
    invalid_options_before_account_commands_skip_primary_discovery \
    invalid_backend_options_skip_primary_discovery invalid_pair_options_skip_primary_discovery; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher --test launcher_entry "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
