#!/usr/bin/env bash
# est_minutes=30 needs=none platform=mac,linux scope=platform-specific kit=none tools=git,python3,cargo
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6693}"
case $(uname -s) in Darwin) default_platform=mac ;; *) default_platform=linux ;; esac
export RUN_PLATFORM="${RUN_PLATFORM:-$default_platform}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6693 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
name=sync::tests::remembered_lan_ip_reaches_the_pinned_hub_and_no_other
cargo test --release -j "${RAGON_RUN_JOBS:-6}" -p ragon-launcher --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
if [[ $(uname -s) == Darwin ]]; then
    # A Mac has no second loopback address: the case says that it is skipped, and why.
    grep -q "^test $name \.\.\. ignored, a Mac has no second IPv4 loopback address" "$RUN_EVIDENCE/cargo.log"
else
    expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
fi
finish_run
