#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac,windows scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6275 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6275 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
name=night_node::tests::no_task_starts_after_the_window_closes
cargo test --profile ci-test -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/6275.log"
expect_cargo_pass "$RUN_EVIDENCE/6275.log" "$name"
case $(uname -s) in
    MINGW* | MSYS*) ;;
    *)
        name=night_node::tests::the_window_end_sets_the_deadline_of_a_run
        cargo test --profile ci-test -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/6275-window.log"
        expect_cargo_pass "$RUN_EVIDENCE/6275-window.log" "$name"
        ;;
esac
finish_run
