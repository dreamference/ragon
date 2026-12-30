#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5968}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5968 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source ragon-rs/image-search ragon-rs/safegit ragon-rs/supervisor/sidecars
name=funnel::tests::a_full_image_that_does_not_decode_is_not_a_winner
cargo test --locked --manifest-path "$fixture/source/ragon-rs/image-search/Cargo.toml" --lib -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
