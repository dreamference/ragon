#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6022 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# Build the real launcher modules with their dependencies, without exporting Codex.
for path in src/mac_engine.rs src/metal_recipe.rs; do
    mkdir -p "$fixture/$(dirname "$path")"
    cp "$RUN_REPO/ragon-rs/$path" "$fixture/$path"
done
cp -R "$RUN_REPO/ragon-rs/"{supervisor,airgapped,log,safegit,vectors} "$fixture/"
cat > "$fixture/Cargo.toml" <<'TOML'
[package]
name = "mac-engine-check"
version = "0.0.0"
edition = "2024"

[dependencies]
ragon-supervisor = { path = "supervisor" }
reqwest = { version = "0.12", default-features = false, features = ["json"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
TOML
printf 'mod mac_engine;\nmod metal_recipe;\n' > "$fixture/src/lib.rs"
test=mac_engine::tests::an_ipv6_probe_gets_an_ipv6_listener
cargo test --manifest-path "$fixture/Cargo.toml" --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
finish_run
