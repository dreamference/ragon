#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo,python3
# Repeated report fetch failures log once and leave the cursor in place until delivery.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7137}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || cat "$RUN_REPO/.ragon-commit" 2>/dev/null || true)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7137 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock

# Match the release export's workspace layout.
cd "$fixture/source/ragon-rs"
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest"
    cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock

failed=0
run_case() {
    local package=$1 name=$2
    shift 2
    local log="$RUN_EVIDENCE/7137-$package.log"
    if ! cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p "$package" "$@" \
        "$name" -- --exact 2>&1 | tee "$log" ||
        ! expect_cargo_pass "$log" "$name"; then
        failed=1
    fi
}
run_case ragon-chat report_fetch_outages_are_logged_once_in_chat --test hub
run_case ragon-signal serve::tests::report_fetch_outages_are_logged_once_in_signal --lib
[[ $failed == 0 ]]
finish_run
