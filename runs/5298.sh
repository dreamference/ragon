#!/usr/bin/env bash
# est_minutes=2 platform=linux
# needs=none
# scope=shared
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
fixture=$(mktemp -d)
if [[ -n "$fixture" ]]; then
    trap 'rm -rf -- "$fixture"' EXIT
    cat > "$fixture/Cargo.toml" <<'MANIFEST'
[workspace]
members = ["tools"]
resolver = "3"

[workspace.dependencies]
serde = { version = "1", features = ["rc"] }
serde_json = "1"
MANIFEST
    mkdir "$fixture/tools"
    if cp -R ragon-rs/tools/Cargo.toml ragon-rs/tools/src ragon-rs/tools/fixtures "$fixture/tools/" &&
        cargo test --manifest-path "$fixture/Cargo.toml" -p ragon-tools "$@"; then
        result=PASS
        status=0
    fi
fi
printf 'RUN-RESULT issue=5298 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
