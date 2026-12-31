#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6367 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0074-tests-apply-patch-move-executable.patch"
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-apply-patch --lib file_update::tests::move_ 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in to_fresh_path_keeps_executable_mode keeps_the_delta_true_when_dest_takes_one_write \
    never_shows_the_old_text_at_dest of_a_read_only_script_keeps_its_mode of_a_changed_read_only_script_applies \
    with_links_refused_makes_no_copy writes_an_ordinary_file_after_a_torn_copy \
    that_cannot_write_dest_leaves_the_source_and_no_part; do
    grep -Fxq "test file_update::tests::move_$name ... ok" "$RUN_EVIDENCE/tests.log" || exit 1
done
grep -Eq '^test result: ok\. 8 passed; 0 failed; 0 ignored' "$RUN_EVIDENCE/tests.log" || exit 1
finish_run
