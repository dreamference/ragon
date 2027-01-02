#!/bin/bash
# est_minutes=8
# needs=none
# The test uses a throwaway cache or state directory and a child with a file-size limit.
set -uo pipefail
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="${RAGON_RUN_HEAD:-unknown}"
result=FAIL
finish() {
    [ -z "${fixture:-}" ] || rm -rf -- "$fixture"
    printf 'RUN-RESULT issue=5852 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
head="$(git rev-parse HEAD 2>/dev/null || printf '%s' "$head")"
fixture="$(mktemp -d)" || exit 1
tar --exclude=target -cf - ragon-rs | tar -xf - -C "$fixture" || exit 1
# The launcher manifest belongs to the patched workspace.
rm -- "$fixture/ragon-rs/Cargo.toml" || exit 1
cd "$fixture" || exit 1
log="$fixture/cargo.log"
if cargo test --manifest-path ragon-rs/web/Cargo.toml --lib 'auth::tests::failed_private_write_removes_its_staging_file' -- --exact > "$log" 2>&1 \
    && grep -Fxq 'test auth::tests::failed_private_write_removes_its_staging_file ... ok' "$log"; then
    result=PASS
fi
tail -n 25 "$log"
[ "$result" = PASS ]
