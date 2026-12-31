#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3,git
# covers: the text handling of a verbatim share path in both places that hand one to Git; no Windows share is used.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6247 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
copy_source ragon-rs
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in copy::verbatim_path_tests::a_verbatim_path_is_given_to_programs_plain; do
    log="$RUN_EVIDENCE/delegate-${name##*::}.log"
    (cd "$fixture/source/ragon-rs/delegate" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target-delegate" cargo test --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export_codex
for name in \
    worktree::tests::a_share_path_loses_the_verbatim_unc_prefix \
    worktree::tests::canonical_paths_lose_windows_verbatim_prefix_for_git; do
    log="$RUN_EVIDENCE/launcher-${name##*::}.log"
    (cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target" cargo test -p ragon-launcher --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
