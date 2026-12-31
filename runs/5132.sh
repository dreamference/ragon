#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=5132 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5132-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 5132 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
cat > "$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
name=ask_client::tests::unattended_ask_reports_a_waiting_command_approval
cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" \
    -j "${CARGO_BUILD_JOBS:-4}" -p ragon-web-server --lib "$name" -- --exact \
    > "$RUN_EVIDENCE/web.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/web.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/web.log" "$name"
finish_run
