#!/usr/bin/env bash
# est_minutes=50 needs=none platform=linux,spark scope=shared kit=none tools=cargo
# covers: certutil's "object was not found" (0x80090011) reads as "the certificate is not in the trust store".
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6393 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
name=certutil_nte_not_found_means_the_certificate_is_absent
cargo test --release -p ragon-launcher --lib "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
grep -Eq "^test .*::$name \.\.\. ok\$" "$RUN_EVIDENCE/tests.log"
finish_run
