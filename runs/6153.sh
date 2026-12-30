#!/usr/bin/env bash
# est_minutes=9 needs=none platform=linux,mac scope=shared kit=none tools=cargo,python3
# covers: A closed emergency page leaves its running takeover alone, and no second one runs beside it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6153 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs
# The launcher manifest belongs to the patched workspace, which this standalone test does not use.
rm -f -- "$fixture/source/ragon-rs/Cargo.toml"
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --test admin_emergency \
    -j "${CARGO_BUILD_JOBS:-4}" a_promote_whose_page_is_closed_ 2>&1 | tee "$RUN_EVIDENCE/6153.log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/6153.log"
finish_run
