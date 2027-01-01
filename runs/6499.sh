#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=6499
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 6499 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$fixture"
cp "$RUN_REPO/ragon-rs/src/worktree.rs" .
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
printf 'mod worktree;\n' > lib.rs
# The one helper of the launcher's root that the module uses.
{
    printf 'use std::path::Path;\n'
    sed -n '/^pub(crate) fn read_config_for_update/,/^}/p' "$RUN_REPO/ragon-rs/src/lib.rs"
} >> lib.rs

# Use the release's real home-directory utilities in the isolated worktree crate.
pin=$(sed -n 's/^CODEX_LOCKFILE_COMMIT: Final\[str\] = "\([0-9a-f]*\)"$/\1/p' \
    "$RUN_REPO/dreamference/runner/codex_branded_builder.py")
[[ $pin =~ ^[0-9a-f]{40}$ ]]
if [[ -n ${RUN_CODEX_SOURCE:-} ]]; then
    codex=$RUN_CODEX_SOURCE
elif [[ -f "$RUN_REPO/codex/codex-rs/utils/home-dir/Cargo.toml" ]]; then
    codex=$RUN_REPO/codex
else
    codex=$fixture/codex-input
    url=$(git config -f "$RUN_REPO/.gitmodules" submodule.codex.url)
    git init -q "$codex"
    git -C "$codex" fetch -q --depth 1 "$url" "$pin"
fi
git -C "$codex" archive "$pin" codex-rs/utils/home-dir codex-rs/utils/absolute-path |
    tar -xf -
cat > Cargo.toml <<'TOML'
[package]
name = "ragon-worktree-proof"
version = "0.0.0"
edition = "2024"

[lib]
path = "lib.rs"

[dependencies]
codex-utils-home-dir = { workspace = true }
ragon-automations-sched = { path = "source/ragon-rs/automations-sched" }
ragon-safegit = { path = "source/ragon-rs/safegit" }
ragon-supervisor = { path = "source/ragon-rs/supervisor" }
chrono = "0.4.43"
libc = "0.2.182"
rand = "0.9"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tempfile = "3.23.0"
toml = "0.9.5"
toml_edit = "0.24.0"

[workspace]
members = ["codex-rs/utils/home-dir", "codex-rs/utils/absolute-path"]
exclude = [
    "source/ragon-rs/airgapped",
    "source/ragon-rs/automations",
    "source/ragon-rs/automations-sched",
    "source/ragon-rs/log",
    "source/ragon-rs/node-locator",
    "source/ragon-rs/node-package",
    "source/ragon-rs/primary-store",
    "source/ragon-rs/safegit",
    "source/ragon-rs/supervisor",
    "source/ragon-rs/telemetry-store",
]

[workspace.package]
version = "0.0.0"
edition = "2024"
license = "Apache-2.0"

[workspace.lints.rust]

[workspace.dependencies]
codex-utils-home-dir = { path = "codex-rs/utils/home-dir" }
codex-utils-absolute-path = { path = "codex-rs/utils/absolute-path" }
dirs = "6"
dunce = "1.0.4"
pretty_assertions = "1.4.1"
schemars = "0.8.22"
serde = { version = "1", features = ["rc"] }
serde_json = "1"
tempfile = "3.23.0"
ts-rs = "11"
TOML
cargo test --manifest-path Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib -- --exact --include-ignored \
    worktree::tests::apply_recovers_after_patch_write_before_receipt \
    worktree::tests::a_failed_git_apply_does_not_block_the_next_apply \
    worktree::tests::the_changed_files_refusal_names_a_way_to_apply_again \
    worktree::tests::an_interrupted_apply_into_a_removed_checkout_does_not_block_others \
    worktree::tests::an_interrupted_apply_survives_git_pruning \
    worktree::tests::a_removal_waits_for_the_apply_in_progress \
    worktree::tests::in_session_discard_waits_for_apply \
    worktree::tests::discard_refuses_when_the_apply_lock_cannot_open \
    worktree::tests::discard_refuses_a_session_whose_record_disappeared \
    worktree::tests::discard_keeps_the_lock_and_checkout_when_the_record_cannot_be_removed |
    tee "$RUN_EVIDENCE/tests.log"
grep -q '10 passed; 0 failed' "$RUN_EVIDENCE/tests.log"
finish_run
