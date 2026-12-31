#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared tools=cargo
# covers: A rebound Matrix bridge does not reuse a send transaction id.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6376}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6376 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in "$fixture"/source/ragon-rs/*/Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest"
    cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > "$fixture/source/ragon-rs/Cargo.toml"
cp "$fixture/source/codex-patches/Cargo.lock" "$fixture/source/ragon-rs/Cargo.lock"
cd "$fixture/source/ragon-rs"
test=matrix::tests::a_new_client_of_the_same_token_uses_a_new_send_transaction_id
CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-chat --lib -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
finish_run
