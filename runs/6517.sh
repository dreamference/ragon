#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3.11
advisor_check() {
    cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --test stream_stages -- \
        --include-ignored --exact "$@"
}
receipt='RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$(dirname "$0")/advisor-crate.bash" 6517 \
    the_time_budget_ends_a_retry_after_slow_setup
