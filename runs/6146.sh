#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo
# covers: `ragon node remote trust-ca` for Windows against a stand-in that answers as certutil.exe does (SHA-1 only, the label in the system's language): the import is seen, a second run imports nothing, another certificate is refused.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6146 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/remote_attach.rs" "$fixture/src/codex-rs/ragon/src/remote_attach.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    the_windows_store_is_read_back_from_what_certutil_really_prints
    a_stored_certificate_with_another_sha256_is_not_the_pinned_one
    an_import_that_leaves_nothing_is_an_error
    the_import_goes_to_the_users_store_only_and_is_read_back
)
cargo test --release -p ragon-launcher --test remote_attach -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
