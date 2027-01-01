#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5981 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
mkdir "$fixture/source"
cd "$RUN_REPO"
tar -cf - --exclude=target -C ragon-rs . |
    tar -xf - -C "$fixture/source"
# Not with --exclude: the tar of a Mac would drop the manifest of every crate.
rm -- "$fixture/source/Cargo.toml"
cargo test --manifest-path "$fixture/source/node-monitor/Cargo.toml" --lib -j "${CARGO_BUILD_JOBS:-4}" \
    host::tests::a_stalled_volume_does_not_block_other_disk_reads -- --exact |
    tee "$RUN_EVIDENCE/5981.log"
expect_cargo_pass "$RUN_EVIDENCE/5981.log" host::tests::a_stalled_volume_does_not_block_other_disk_reads
cargo test --manifest-path "$fixture/source/node-monitor/Cargo.toml" --test disk_probe -j "${CARGO_BUILD_JOBS:-4}" \
    the_built_monitor_answers_a_disk_probe -- --exact |
    tee "$RUN_EVIDENCE/5981-worker.log"
expect_cargo_pass "$RUN_EVIDENCE/5981-worker.log" the_built_monitor_answers_a_disk_probe
finish_run
