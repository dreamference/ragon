#!/usr/bin/env bash
# est_minutes=35 needs=none platform=spark scope=platform kit=none tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6647 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
(cd "$fixture/source" && python3 - "$fixture/src" <<'PY'
import sys

from dreamference.runner.codex_test_runner import CodexTestRunner

sys.exit(not CodexTestRunner.apply_test_overlay(sys.argv[1]))
PY
)
# The fixture is private, but compiler subprocesses need short temporary paths.
export TMPDIR=/tmp CARGO_INCREMENTAL=0 RUST_MIN_STACK=16777216
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target}
read -r profile host < <(cd "$RUN_REPO" && python3 - <<'PY'
import os
import tempfile

from dreamference.runner import codex_test_runner as runner

runner.TEST_TARGET_DIR = os.environ["CARGO_TARGET_DIR"]
with tempfile.TemporaryDirectory() as temp_dir:
    environment = runner.CodexTestRunner.environment({}, "", 6, temp_dir)
    print(runner.CARGO_PROFILE, environment["CARGO_BIN_EXE_codex_code_mode_host"])
PY
)
cd "$fixture/src/codex-rs"
export CARGO_PROFILE_CI_TEST_DEBUG=false CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
cargo build --profile "$profile" -p codex-code-mode-host > "$RUN_EVIDENCE/build.log" 2>&1
if [[ ! -x $host ]]; then
    printf 'Built code-mode host is missing or not executable: %s\n' "$host" >&2
    exit 1
fi
for test in suite::code_mode::code_mode_can_apply_patch_via_nested_tool \
    suite::hooks::post_tool_use_runs_after_apply_patch_in_exec_command::code_mode; do
    log="$RUN_EVIDENCE/${test##*::}.log"
    env "CARGO_BIN_EXE_codex-code-mode-host=$host" "CARGO_BIN_EXE_codex_code_mode_host=$host" \
        cargo test --profile "$profile" -p codex-core --test all "$test" -- --exact > "$log" 2>&1
    expect_cargo_pass "$log" "$test"
done
finish_run
