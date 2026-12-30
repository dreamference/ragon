#!/usr/bin/env bash
# est_minutes=8 needs=none tools=cargo
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 6181 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 8 --lib a_job_whose_program_is_gone_is_listed_as_interrupted
finish_run
