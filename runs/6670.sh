#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
# The board test is unix-only: it proves the reply contract, not a run on Windows.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6670 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6670-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6670 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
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
    cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-web-server --lib -- \
        the_board_reads_a_log_the_native_runner_answers a_log_read_settles_a_job_whose_program_is_gone
) > "$RUN_EVIDENCE/web.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/web.log"; exit 1; }
for name in runtime::tests::the_board_reads_a_log_the_native_runner_answers \
    native_runner::tests::a_log_read_settles_a_job_whose_program_is_gone; do
    grep -Fxq "test admin::$name ... ok" "$RUN_EVIDENCE/web.log"
done
finish_run
