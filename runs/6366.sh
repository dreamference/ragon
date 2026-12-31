#!/usr/bin/env bash
# Tracker #6366: a Signal bridge restarted with a question unanswered says so instead of dropping it silently.
# Stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6366 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = [%s]\n' '"signal"' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-signal --lib -- a_restart_recovers_or_reports 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in serve::tests::a_restart_recovers_or_reports_accepted_questions; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
