#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=cargo,git
# covers: What the sandbox is asked for on Windows, read as text, and the file at HEAD as ruff gets it, also through the kit's real sandbox. The Windows run is 6128.ps1.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6128 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
DREAMFERENCE_DELEGATE_RAGON=$(linux_launcher) || exit 1
export DREAMFERENCE_DELEGATE_RAGON

copy_source ragon-rs/delegate ragon-rs/safegit ragon-rs/airgapped
for test_name in exec::tests::on_windows_the_sandbox_is_asked_for_windows_own_programs \
    task::tests::the_findings_at_head_come_without_a_posix_shell \
    task::tests::ruff_reads_the_bytes_of_the_file_at_head \
    task::tests::a_long_file_at_head_is_read_to_its_end \
    task::tests::a_file_at_head_that_cannot_be_read_is_no_new_file \
    task::tests::a_ruff_that_did_not_check_the_file_at_head_gives_no_findings \
    task::tests::the_gate_does_not_pass_on_a_ruff_that_failed_at_head \
    task::tests::the_gate_rejects_an_error_from_working_tree_ruff \
    task::tests::venv_tool_finds_the_windows_environment \
    task::tests::the_findings_at_head_come_through_the_real_sandbox; do
    log="$RUN_EVIDENCE/6128-${test_name##*::}.log"
    cargo test --manifest-path "$fixture/source/ragon-rs/delegate/Cargo.toml" --lib -- \
        "$test_name" --exact --include-ignored 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$test_name"
done
finish_run
