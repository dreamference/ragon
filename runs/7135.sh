#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
# ragon web ask ends with an error when its turn did not complete; a search that gives nothing says why.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=7135 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-7135-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 7135 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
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
for name in ask_client::tests::an_ask_whose_turn_did_not_complete_fails ask::tests::a_search_without_an_answer_says_why; do
    log=$RUN_EVIDENCE/${name//:/-}.log
    cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" \
        -j "${CARGO_BUILD_JOBS:-4}" -p ragon-web-server --lib "$name" -- --exact \
        > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name"
done
finish_run
