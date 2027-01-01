#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none
# The accounts test starts its own primary and drives the chat hub on loopback.
set -uo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=$(git -C "$repo" rev-parse HEAD 2>/dev/null || cat "$repo/.ragon-commit" 2>/dev/null || echo unknown)
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
[[ $platform != darwin ]] || platform=mac
result=FAIL
work=
finish() {
    if [[ -n $work ]]; then
        rm -rf -- "$work"
    fi
    printf 'RUN-RESULT issue=6918 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

if [[ ! $head =~ ^[0-9a-f]{40}$ || $head != "${RUN_HEAD:-$head}" ]]; then
    echo "Expected the requested source commit, found $head" >&2
    exit 1
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6918.XXXXXX") || exit 1
work=$(cd "$work" && pwd -P) || exit 1
if ! (cd "$repo" && tar --exclude=target -cf - ragon-rs tests/fixtures codex-patches/Cargo.lock) |
    tar -xf - -C "$work"; then
    exit 1
fi

# Use the release dependency versions in a workspace scoped to the chat crate.
for manifest in "$work"/ragon-rs/*/Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$work/manifest" &&
        cat "$work/manifest" > "$manifest" || exit 1
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat"]\n' > "$work/ragon-rs/Cargo.toml" || exit 1
cp "$work/codex-patches/Cargo.lock" "$work/ragon-rs/Cargo.lock" || exit 1
(
    cd "$work/ragon-rs" || exit 1
    TMPDIR="$work" CARGO_INCREMENTAL=0 cargo test --release -j "${CARGO_BUILD_JOBS:-4}" \
        --target-dir "${CARGO_TARGET_DIR:-$work/target}" -p ragon-chat --test accounts -- \
        --exact a_revoked_chat_is_told_to_pair_again_when_it_asks
) > "$work/test.log" 2>&1
rc=$?
tail -n 25 "$work/test.log"
if [[ $rc == 0 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$work/test.log"; then
    result=PASS
    exit 0
fi
exit 1
