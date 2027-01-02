#!/usr/bin/env bash
# Mac picture-input preference, daemon accounts, local network sharing and older engine pin.
# est_minutes=15 needs=none platform=mac,linux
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
mkdir -p "$work/proof/src" "$work/proof/tests" || exit 1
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
#[cfg(not(test))]
#[path = "../../ragon-rs/src/vision.rs"]
pub mod vision;
RS
# Link the production catalog as a library and test the Mac payload on its own.
cat > "$work/proof/tests/catalog.rs" <<'RS'
use mac_picture_input_proof::vision::{image_input_from_info, input_modalities};
use serde_json::json;

#[test]
fn metal_advertises_pictures_only_when_the_engine_reports_support() {
    for (info, expected) in [
        (json!({"backend": "metal"}), json!(["text"])),
        (json!({"backend": "metal", "has_image_understanding": false}), json!(["text"])),
        (json!({"backend": "metal", "has_image_understanding": true}), json!(["text", "image"])),
    ] {
        assert_eq!(input_modalities(image_input_from_info(&info)), Some(expected));
    }
}
RS
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$work/target"}
cargo test -j "${CARGO_BUILD_JOBS:-6}" --manifest-path "$work/proof/Cargo.toml" --lib --test catalog || exit 1
cargo test -j "${CARGO_BUILD_JOBS:-6}" --manifest-path "$work/ragon-rs/supervisor/Cargo.toml" --lib mac_pictures || exit 1
cargo test -j "${CARGO_BUILD_JOBS:-6}" --manifest-path "$work/ragon-rs/web/Cargo.toml" --lib an_installed_mac_node_passes_the_lan_check_of_both_commands || exit 1
result=PASS
