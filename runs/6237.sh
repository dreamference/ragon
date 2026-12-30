#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6237 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 6237 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/skills ragon-rs/safegit
cd "$fixture/source/ragon-rs/skills"
name=install::tests::failed_origin_write_does_not_publish_skill
cargo test --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/skills.log"
expect_cargo_pass "$RUN_EVIDENCE/skills.log" "$name"
finish_run
