#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-6595}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6595 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
export_codex
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
for test in judge_reply_byte_limit_applies_without_a_content_length \
    a_model_list_over_the_byte_limit_gives_no_judge \
    judge_byte_limit_failures_report_the_stub_and_judge_log; do
    name="night_run::tests::$test"
    cargo test --release -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/$test.log" "$name"
done
finish_run
