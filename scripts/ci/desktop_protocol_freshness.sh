#!/usr/bin/env bash
# Regenerate the experimental snapshot from the patched Rust types in the build export.
# Usage: scripts/ci/desktop_protocol_freshness.sh <build cache>
set -euo pipefail

cache="$(cd "${1:?usage: desktop_protocol_freshness.sh <build cache>}" && pwd)"
cd "$cache/src/codex-rs"
archive=app-server-exports-experimental.json.zst
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
unset CODEX_APP_SERVER_SCHEMA_PRETTIER
CARGO_PROFILE_RELEASE_DEBUG=none CARGO_PROFILE_RELEASE_STRIP=debuginfo \
CODEX_APP_SERVER_SCHEMA_ROOT="$work" CODEX_APP_SERVER_SCHEMA_EXPERIMENTAL=1 \
  cargo test --release --target-dir "$cache/target" -p codex-app-server-protocol --lib \
    schema_fixtures_tests::write_schema_fixtures_from_env -- --ignored --exact

# Compare the JSON payloads so compression differences do not affect the result.
zstd -dc "app-server-protocol/schema/precomputed/$archive" > "$work/embedded.json"
zstd -dc "$work/precomputed/$archive" > "$work/generated.json"
if ! cmp -s "$work/embedded.json" "$work/generated.json"; then
  echo "The experimental export is stale. Regenerate codex-patches/$archive from the patched Rust protocol." >&2
  exit 1
fi
echo "Experimental export matches the patched Rust protocol"
