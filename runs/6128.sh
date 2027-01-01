#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=cargo,git
# covers: What the sandbox is asked for on Windows, read as text, and the findings at HEAD without a shell. The Windows run is 6128.ps1.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6128 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/delegate ragon-rs/safegit ragon-rs/airgapped
for test_name in exec::tests::on_windows_the_sandbox_is_asked_for_windows_own_programs \
    task::tests::the_findings_at_head_come_without_a_posix_shell; do
    log="$RUN_EVIDENCE/6128-${test_name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/delegate/Cargo.toml" --lib -- \
        "$test_name" --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
