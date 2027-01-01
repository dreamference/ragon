#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11,pytest
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5966}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5966 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source ragon-rs/image-search ragon-rs/safegit ragon-rs/supervisor/sidecars
name=store::tests::a_file_without_a_row_is_collected
cargo test --locked --manifest-path "$fixture/source/ragon-rs/image-search/Cargo.toml" --lib -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
(
    cd "$RUN_REPO"
    HOME="$fixture" "${RUN_PYTHON:-python3}" -m pytest -q --runxfail \
        tests/test_image_search_service.py::test_garbage_collection_counts_a_jpeg_left_by_a_failed_insert \
        tests/test_image_search_service.py::test_garbage_collection_keeps_a_failed_unlink_in_the_volume
) 2>&1 | tee "$RUN_EVIDENCE/python-tests.log"
grep -Eq '(^|[[:space:]])2 passed([[:space:]]|$)' "$RUN_EVIDENCE/python-tests.log"
finish_run
