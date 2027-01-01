#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl
# covers: Signal removal follows the primary's bindings pages and deletes only the matching binding.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7078}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7078 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-launcher --test auth_commands 2>&1 | tee "$RUN_EVIDENCE/auth_commands.log"
grep -Fxq 'test pair_signal_remove_reads_bindings_in_pages ... ok' "$RUN_EVIDENCE/auth_commands.log"
grep -Fxq 'test pair_signal_remove_refuses_a_page_over_the_size_limit ... ok' "$RUN_EVIDENCE/auth_commands.log"
finish_run
