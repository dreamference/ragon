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
    printf 'RUN-RESULT issue=5852 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
head="$(git rev-parse HEAD 2>/dev/null || printf '%s' "$head")"
log="$(mktemp)" || exit 1
if cargo test --manifest-path ragon-rs/web/Cargo.toml --lib 'auth::tests::failed_private_write_removes_its_staging_file' -- --exact > "$log" 2>&1 \
    && grep -Fxq 'test auth::tests::failed_private_write_removes_its_staging_file ... ok' "$log"; then
    result=PASS
fi
tail -n 25 "$log"
[ "$result" = PASS ]
