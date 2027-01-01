#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3
# A word after `--` is the prompt: the launcher starts no command for it.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6020 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
cases=(
    tests::a_word_after_the_separator_is_not_run_as_a_command
    chat::tests::a_prompt_after_the_separator_is_not_refused_on_a_secondary
    refine::tests::a_word_after_the_separator_is_the_prompt_and_not_a_command
)
log="$RUN_EVIDENCE/launcher.log"
cargo test --release -p ragon-launcher --lib -- --exact "${cases[@]}" 2>&1 | tee "$log"
for test_name in "${cases[@]}"; do
    grep -Fxq "test $test_name ... ok" "$log"
done
grep -Eq '^test result: ok\. 3 passed; 0 failed; 0 ignored;' "$log"
finish_run
