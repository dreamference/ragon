#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared tools=cargo
# covers: what the primary's web gate answers about bindings is read up to a limit.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7029}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7029 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in "$fixture"/source/ragon-rs/*/Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest"
    cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > "$fixture/source/ragon-rs/Cargo.toml"
cp "$fixture/source/codex-patches/Cargo.lock" "$fixture/source/ragon-rs/Cargo.lock"
cd "$fixture/source/ragon-rs"
CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    -p ragon-chat --test gate_reply_limit 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
grep -Eq '^test result: ok\. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out' "$RUN_EVIDENCE/cargo.log"
finish_run
