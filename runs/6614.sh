#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=platform-specific kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6614
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6614 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source .
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in linux_unit_text_allows_pre_notify_binary linux_web_start_fails_when_service_never_becomes_ready; do
    test_name="cli::tests::$name"
    log="$RUN_EVIDENCE/$name.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib "$test_name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
