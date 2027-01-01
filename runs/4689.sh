#!/usr/bin/env bash
# Mac picture-input preference with a stand-in engine, including a simulated older pin.
# est_minutes=8 needs=none platform=mac,linux
set -uo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd -P)
head=$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)
case $(uname -s) in Darwin) platform=mac ;; *) platform=linux ;; esac
result=FAIL
work=
finish() {
    [[ -z $work ]] || rm -rf -- "$work"
    printf 'RUN-RESULT issue=4689 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT
trap 'exit 1' INT TERM HUP

work=$(mktemp -d) || exit 1
# Compile the production modules with the standalone supervisor without building Codex.
mkdir -p "$work/proof/src" || exit 1
(cd "$repo" && tar --exclude=target -cf - ragon-rs) | tar -xf - -C "$work" || exit 1
rm "$work/ragon-rs/Cargo.toml" || exit 1
cat > "$work/proof/Cargo.toml" <<'TOML'
[package]
name = "mac-picture-input-proof"
version = "0.1.0"
edition = "2024"

[dependencies]
ragon-supervisor = { path = "../ragon-rs/supervisor" }
reqwest = { version = "0.12", default-features = false, features = ["json"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tempfile = "3"
tokio = { version = "1", features = ["full"] }
toml_edit = "0.22"
TOML
cat > "$work/proof/src/lib.rs" <<'RS'
#[path = "../../ragon-rs/src/mac_engine.rs"]
pub mod mac_engine;
#[path = "../../ragon-rs/src/metal_recipe.rs"]
pub mod metal_recipe;
#[path = "../../ragon-rs/src/vision.rs"]
pub mod vision;
RS
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$work/target"}
cargo test -j "${CARGO_BUILD_JOBS:-6}" --manifest-path "$work/proof/Cargo.toml" --lib || exit 1
cargo test -j "${CARGO_BUILD_JOBS:-6}" --manifest-path "$work/ragon-rs/supervisor/Cargo.toml" --lib mac_pictures || exit 1
result=PASS
