#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# The real chat hub answers all three /whoami requests even when the primary is slow.
set -euo pipefail

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-6950}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6950-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6950 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
for manifest in "$fixture"/source/ragon-rs/*/Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest"
    cp "$fixture/manifest" "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > "$fixture/source/ragon-rs/Cargo.toml"
cp "$fixture/source/codex-patches/Cargo.lock" "$fixture/source/ragon-rs/Cargo.lock"

cd "$fixture/source/ragon-rs"
name=whoami_names_the_account_and_node_of_the_chat_that_asks
log="$RUN_EVIDENCE/accounts.log"
CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-chat --test accounts -- --test-threads=4 \
    > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
grep -Fxq "test $name ... ok" "$log"
grep -Eq '^test result: ok\. ([2-9]|[1-9][0-9]+) passed; 0 failed; 0 ignored; 0 measured; 0 filtered out' "$log"
finish_run
