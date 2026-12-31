#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6671 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6671-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6671 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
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
(
    cd "$fixture/source/ragon-rs"
    cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-web-server --lib -- repo_commit_
) > "$RUN_EVIDENCE/web.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/web.log"; exit 1; }
grep -Fxq "test chat_repos::tests::repo_commit_completes_a_merge_the_agent_resolved ... ok" "$RUN_EVIDENCE/web.log"
grep -Fxq "test chat_repos::tests::repo_commit_refuses_while_one_file_keeps_its_markers ... ok" "$RUN_EVIDENCE/web.log"
grep -Fxq "test chat_repos::tests::repo_commit_refuses_an_untouched_conflict_without_markers ... ok" "$RUN_EVIDENCE/web.log"
grep -Fxq "test chat_repos::tests::repo_commit_refuses_unmerged_index ... ok" "$RUN_EVIDENCE/web.log"
finish_run
