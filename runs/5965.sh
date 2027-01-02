#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3,git
# covers: a --profile name with no file is refused with the name and the file; a saved or empty profile still loads;
# a profile removed between a metadata request and its read is refused too, and an unnamed settings file stays optional.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5965 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export_codex
for name in tests::a_profile_without_its_file_is_refused tests::a_profile_removed_before_its_read_is_refused; do
    log="$RUN_EVIDENCE/${name#tests::}.log"
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target" cargo test -p ragon-launcher --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
