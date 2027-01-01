# Prepare a standalone crate using the launcher's worktree module and its real dependencies.
prepare_worktree_proof() {
local pin codex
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
}
