#!/usr/bin/env bash
# est_minutes=6
# needs=none
# Check the advisor crate's setup test target with Clippy, using the pinned workspace dependencies.

advisor_check() {
    cargo clippy -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --test setup -- -D clippy::ptr_arg
}

RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
receipt='RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$(dirname "$0")/advisor-crate.bash" 5093
