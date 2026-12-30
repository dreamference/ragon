#!/usr/bin/env bash
# est_minutes=9 needs=none platform=linux,mac scope=shared kit=none tools=cargo,python3
# covers: Concurrent job writers of a Mac or Windows node lose no row, end or receipt.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6151 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs
# The launcher manifest belongs to the patched workspace, which this standalone test does not use.
rm -f -- "$fixture/source/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    -j "${CARGO_BUILD_JOBS:-4}" jobs_6151_ 2>&1 | tee "$RUN_EVIDENCE/6151.log"
grep -Eq '^test result: ok\. 2 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/6151.log"
finish_run
