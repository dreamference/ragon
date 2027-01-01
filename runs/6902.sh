#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared tools=python3.11,bwrap,git,cargo
# covers: Patches of the built ragon in unusual files, a /worktree edit that /worktree apply brings
#   home, and the release steps that run these tests and the direct exec-server's.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6902 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RAGON_BIN:-} || -n ${RUN_KIT:-} ]]; then
    require_kit || exit 1
    RAGON_BIN=$(linux_launcher) || exit 1
fi
export RAGON_BIN RAGON_STAND_IN_BIN="$RAGON_BIN" RAGON_RELEASE_GATE=1
prepare_run_python pexpect pyte || exit 1
cd "$RUN_REPO"
run_pytest 8 \
    tests/test_sandbox_binary.py::test_a_patch_keeps_the_line_endings_of_a_crlf_file \
    tests/test_sandbox_binary.py::test_a_patch_that_moves_a_file_keeps_its_mode \
    tests/test_sandbox_binary.py::test_a_patch_whose_write_fails_leaves_the_file_as_it_was \
    tests/test_sandbox_binary.py::test_a_patch_outside_the_workspace_changes_nothing \
    tests/test_ragon_session_with_stand_in.py::test_a_worktree_sessions_edit_reaches_the_checkout_only_with_apply \
    tests/test_ci_built_program_lanes.py::test_a_skipped_proof_of_the_built_ragon_fails_the_release_build \
    tests/test_ci_built_program_lanes.py::test_the_release_build_runs_the_patch_and_worktree_tests || exit 1
workspace=${RUN_CODEX_WORKSPACE:-$HOME/.cache/dreamference/ragon-codex/src/codex-rs}
export RAGON_DIRECT_EXECUTOR_PROOF
RAGON_DIRECT_EXECUTOR_PROOF=$(realpath "$RAGON_BIN")
(
    cd "$workspace"
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/dreamference/ragon-codex/target}" \
    CARGO_PROFILE_RELEASE_DEBUG=none CARGO_PROFILE_RELEASE_STRIP=debuginfo \
        cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher \
        --test direct_executor -- --ignored --nocapture
) 2>&1 | tee "$RUN_EVIDENCE/direct-executor.log"
grep -q '^test result: ok\. 2 passed; 0 failed; 0 ignored' "$RUN_EVIDENCE/direct-executor.log"
finish_run
