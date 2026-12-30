#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-5953}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5953 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

# The exporter fetches its own Codex checkout. Keep any existing submodule outside its fixture.
if [[ -L "$RUN_REPO/codex" || -e "$RUN_REPO/codex/.git" ]]; then
    mkdir "$fixture/checkout"
    git -C "$RUN_REPO" archive HEAD | tar -xf - -C "$fixture/checkout"
    export RUN_REPO="$fixture/checkout"
fi
export_codex
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
name=update::tests::the_sweep_leaves_files_that_are_not_moved_aside_programs
cargo test --profile ci-test -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/sweep.log"
expect_cargo_pass "$RUN_EVIDENCE/sweep.log" "$name"
finish_run
