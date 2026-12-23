#!/bin/sh
# Builds the web crate's `serve` example (ragon-rs/web/examples/serve.rs: the same `run_cli` that
# `ragon web serve` runs) for the desktop's real-node tests, and prints its path. The web crate's own
# path dependencies (ragon-log, ragon-masking) take their versions from the Codex workspace, which a
# checkout does not carry, so a scratch copy gets those lines pinned. Usage: build-web.sh <repo> <scratch dir>
set -eu
repo="$1"; work="$2"
mkdir -p "$work"
rsync -a --delete --exclude target --exclude /Cargo.toml --exclude /Cargo.lock --exclude /src --exclude /tests "$repo/ragon-rs/" "$work/"
for crate in log masking; do
  sed -i -E 's/^version\.workspace = true/version = "0.1.0"/; s/^edition\.workspace = true/edition = "2024"/; /^license\.workspace = true/d; s/^([a-z_0-9-]+) = \{ workspace = true \}/\1 = "1"/; s/\{ workspace = true, /{ version = "1", /; s/^hmac = "1"/hmac = "0.12"/; s/^sha2 = "1"/sha2 = "0.10"/' "$work/$crate/Cargo.toml"
done
(cd "$work/web" && cargo build --release --example serve >&2)
echo "$work/web/target/release/examples/serve"
