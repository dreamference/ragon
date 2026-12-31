#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: a first remote setup that fails while it changes the box leaves a note of the box, and `remote remove` (with and without --purge) cleans that box.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6173 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/remote_setup.rs" "$fixture/src/codex-rs/ragon/src/remote_setup.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    remote_join::primary::setup::tests::a_first_deploy_that_fails_on_the_box_is_cleaned_there_by_remove
    remote_join::primary::setup::tests::the_note_of_an_unfinished_box_goes_with_the_record_or_the_removal
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
