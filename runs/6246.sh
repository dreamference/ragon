#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3,git
# covers: hashing, showing, checking and adding a skill folder never open a named pipe in it; Unix only.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6246 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
copy_source ragon-rs
# The crate builds outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
for name in install::tests::file_hashes_does_not_open_a_fifo install::tests::adding_a_folder_with_a_pipe_does_not_open_it \
    install::tests::a_skill_md_pipe_is_not_opened report::tests::show_does_not_open_a_licence_pipe \
    install::tests::skill_reads_keep_a_nonblocking_open_handle_across_rename; do
    log="$RUN_EVIDENCE/skills-${name##*::}.log"
    (cd "$fixture/source/ragon-rs/skills" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target-skills" cargo test --lib "$name" -- --exact) 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
export_codex
name=skills::tests::skill_show_does_not_open_a_licence_pipe
(cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="${RUN_TARGET_CACHE:-$fixture}/target" cargo test -p ragon-launcher --lib "$name" -- --exact) 2>&1 | tee "$RUN_EVIDENCE/launcher-show.log"
expect_cargo_pass "$RUN_EVIDENCE/launcher-show.log" "$name" || exit 1
finish_run
