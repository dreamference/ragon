#!/usr/bin/env bash
# Run script for tracker #6730: an empty stored image counts as absent.
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6730}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
# A compiler cache server started later would keep its temporary files in the fixture, which is
# removed at the end; start it now, where it stays usable.
"${SCCACHE:-$HOME/.cargo/bin/sccache}" --start-server >/dev/null 2>&1 || true
source "$RUN_REPO/runs/common.bash"
start_run 6730 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
prepare_run_python Pillow
copy_source dreamference tests ragon-rs/image-search ragon-rs/safegit ragon-rs/supervisor/sidecars
cd "$fixture/source"
suite=tests/test_image_search_service.py
run_pytest 3 "$suite::test_an_empty_stored_file_counts_as_absent" "$suite::test_a_new_image_is_flushed_before_its_row_is_recorded" "$suite::test_an_empty_stored_image_is_not_served"
for name in store::tests::an_empty_file_counts_as_absent service::tests::an_empty_stored_image_is_not_served; do
    cargo test --locked --manifest-path ragon-rs/image-search/Cargo.toml --lib -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
    expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
done
finish_run
