#!/bin/bash
# est_minutes=8
# needs=none
# The test uses a throwaway cache or state directory and a child with a file-size limit.
set -u
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="${RAGON_RUN_HEAD:-unknown}"
result=FAIL
finish() {
    [ -z "${log:-}" ] || rm -f -- "$log"
    printf 'RUN-RESULT issue=5853 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
head="$(git rev-parse HEAD 2>/dev/null || printf '%s' "$head")"
log="$(mktemp)" || exit 1
if cargo test --locked --manifest-path ragon-web-rs/Cargo.toml --lib 'cache::tests::failed_cache_write_removes_staging' -- --exact > "$log" 2>&1 \
    && grep -Fxq 'test cache::tests::failed_cache_write_removes_staging ... ok' "$log"; then
    result=PASS
fi
tail -n 25 "$log"
[ "$result" = PASS ]
