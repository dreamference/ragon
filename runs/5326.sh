#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo
# covers: /users typed in the terminal app reaches the proven primary with the password unchanged, and a queued one is not sent.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5326 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The test-only patches of `ragon-admin codex test`.
(cd "$fixture/source" && HOME="$fixture" python3 - "$fixture/src" <<'PYTHON')
import sys

from dreamference.runner.codex_test_runner import CodexTestRunner

CodexTestRunner.reset_workspace_version(sys.argv[1])
if not CodexTestRunner.apply_test_overlay(sys.argv[1]):
    sys.exit("Could not apply the test patches")
PYTHON
cd "$fixture/src/codex-rs"
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
export RUST_MIN_STACK=8388608
for name in users_sends_the_password_as_typed_in_the_composer a_queued_users_action_is_refused_since_its_blanks_are_gone; do
    name=chatwidget::tests::slash_commands::$name
    cargo test --profile ci-test -p codex-tui --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
    expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
done
finish_run
