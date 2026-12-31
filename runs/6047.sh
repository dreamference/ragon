#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared tools=cargo
# covers: A WeCom approval lost with the connection is reported as not shown.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6047}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6047 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in "$fixture"/source/ragon-rs/*/Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest"
    cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > "$fixture/source/ragon-rs/Cargo.toml"
cp "$fixture/source/codex-patches/Cargo.lock" "$fixture/source/ragon-rs/Cargo.lock"
cd "$fixture/source/ragon-rs"
for test in an_approval_dropped_with_the_connection_is_reported_to_the_hub \
    approvals_are_reported_while_wecom_cannot_be_reached \
    a_withheld_rest_of_an_approval_is_reported_to_the_hub; do
    CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
        -p ragon-chat --test wecom -- --exact "$test" 2>&1 | tee "$RUN_EVIDENCE/cargo-$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/cargo-$test.log" "$test"
done
finish_run
