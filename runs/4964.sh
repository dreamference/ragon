#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: Discard of an automation run is refused, with the folder's name, while its worktree holds a nested git repository or a submodule's commits, and changes nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4964 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs contracts || exit 1
cd "$fixture/source"
# The scheduler builds outside the Codex workspace.
rm ragon-rs/Cargo.toml
log="$RUN_EVIDENCE/cargo.log"
names=(
    discard_is_refused_while_a_nested_repository_holds_work
    discard_is_refused_while_a_nested_repository_has_a_commit_only_a_tag_names
    discard_is_refused_while_a_nested_repository_has_no_commit_yet
    discard_is_refused_while_a_submodule_has_a_commit_nobody_else_has
    discard_is_refused_while_the_folder_of_a_submodule_not_checked_out_holds_a_file
    discard_still_removes_a_worktree_whose_submodule_was_never_checked_out
)
# The file systems of macOS have no such name.
[[ $(uname -s) != Linux ]] ||
    names+=(discard_is_refused_while_the_folder_of_a_submodule_with_a_name_that_is_not_utf8_holds_a_file)
CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    cargo test --manifest-path ragon-rs/automations-sched/Cargo.toml --test api -- --exact "${names[@]}" > "$log" 2>&1 ||
    { tail -n 40 "$log"; exit 1; }
tail -n 12 "$log"
for name in "${names[@]}"; do
    grep -Fxq "test $name ... ok" "$log" || exit 1
done
finish_run
