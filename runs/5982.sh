#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5982 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
mkdir "$fixture/source"
cd "$RUN_REPO"
tar -cf - --exclude=target -C ragon-rs . |
    tar -xf - -C "$fixture/source"
# Not with --exclude: the tar of a Mac would drop the manifest of every crate.
rm -- "$fixture/source/Cargo.toml"
cargo test --manifest-path "$fixture/source/node-monitor/Cargo.toml" --lib -j "${CARGO_BUILD_JOBS:-4}" \
    disk::tests::the_configured_docker_data_root_is_watched -- --exact |
    tee "$RUN_EVIDENCE/5982.log"
expect_cargo_pass "$RUN_EVIDENCE/5982.log" disk::tests::the_configured_docker_data_root_is_watched
finish_run
