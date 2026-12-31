#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,cargo
# covers: a certificate reload that failed (Docker refused the restart, or the old leaf stayed) is due again until the control plane is seen presenting the new one, also after an upgrade from a version that left no marker, and with a served key that is not the one on disk; the native renewal too.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6205 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
file=tests/test_remote_public_certificate.py
run_pytest 10 "$file::test_a_reload_that_was_not_seen_is_due_until_the_control_plane_shows_the_leaf" \
    "$file::test_the_served_certificate_is_due_when_it_differs_from_legos" \
    "$file::test_a_live_leaf_that_is_not_the_one_on_disk_is_due_without_a_marker" \
    "$file::test_a_pair_that_is_presented_or_waits_for_the_next_start_is_not_due" \
    "$file::test_a_served_key_that_is_not_legos_is_due_beside_the_right_certificate" \
    "$file::test_the_daily_renewal_reloads_what_an_older_version_left_unloaded" || exit 1
copy_source ragon-rs contracts dreamference
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
name=public_cert::tests::a_live_certificate_that_is_not_the_one_on_disk_is_reloaded_without_a_marker
(cd "$fixture/source/ragon-rs" && cargo test --manifest-path remote-node/Cargo.toml --lib -- --exact "$name") 2>&1 |
    tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
