#!/usr/bin/env bash
# est_minutes=9 needs=none platform=linux,mac scope=platform-specific kit=none tools=cargo,python3
# covers: The native job index returns the identity of the unreachable member's row.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6429 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs
rm -f -- "$fixture/source/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" jobs_6429_unknown_returns_the_row_identity 2>&1 |
    tee "$RUN_EVIDENCE/6429.log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/6429.log"
finish_run
